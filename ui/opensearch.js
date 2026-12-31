// OpenSearch 항목: 저장한 접속 정보로 접속해, 왼쪽의 버튼을 누르면 클러스터의 현황(개요·노드·인덱스·샤드·디스크…)을 보고,
// Dev Tools에서 요청을 직접 보낸다(opensearch-console.js).
//
// - 스스로 접속하지 않는다: 사용자가 [접속]을 눌렀을 때만 접속하고, 다시 켠 뒤에는 접속하지 않은 채로 되살아난다.
//   현황도 버튼이나 [새로 고침]을 눌렀을 때만 읽는다(주기적으로 읽지 않는다).
// - 현황 화면은 읽기만 한다. 바꾸는 일은 Dev Tools에서 하고, 읽기 전용 접속이면 앱이 바꾸는 요청을 보내지 않는다.
// - 비밀번호는 앱이 암호화해 저장하고 화면에는 돌려주지 않는다.
// - Elasticsearch 7 이상도 같은 방식으로 답하는 만큼은 된다.

import { exportConnections, importConnections, onConnsImported } from './conns.js';
import { watchCodeFont } from './code.js';
import { bytesText, createConsole, createViewer } from './opensearch-console.js';

let api = null; // { invoke, make, openPopup, setStatus, showMenu }

export function initOpensearch(given) {
  api = given;
}

// 형식과 정렬 규칙은 한 번만 만든다: 부를 때마다 만들면 줄이 수만 개인 표에서 몇 초가 걸린다.
const NUMBER = new Intl.NumberFormat('ko-KR');
const COLLATOR = new Intl.Collator('ko', { numeric: true });
const count = (n) => (n == null || n === '' || !Number.isFinite(Number(n)) ? '' : NUMBER.format(Number(n)));
const hostOf = (url) => String(url || '').replace(/^https?:\/\//i, '').split('/')[0];
export const labelOf = (conn) => conn.name || hostOf(conn.url) || 'OpenSearch';
const asksPassword = (conn) => !!conn.user && !conn.has_password;
const placeText = (conn) => `${conn.user ? `${conn.user} · ` : ''}${conn.url}`;
const enc = encodeURIComponent;

/** 표에 처음 그리는 줄 수와 [더 보기]로 늘리는 줄 수. */
const PAGE = 500;

// ───────────────────────── 접속 정보 창 ─────────────────────────

/**
 * 접속 정보를 더하거나 고치는 창. 저장하면 `done(info, thenConnect, password)`를 부른다
 * (`password`는 저장하지 않기로 한 비밀번호. 바로 접속할 때 한 번만 쓴다).
 */
export function showOsConnForm(fill, done) {
  const { invoke, make, openPopup, setStatus } = api;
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
  const $name = input('(선택) 예: 운영 로그', fill?.name);
  const $url = input('https://search.example.com:9200', fill?.url, '포트까지 전체 주소');
  const $user = input('(선택) 계정이 없는 서버면 비움', fill?.user);
  const $password = input(editing && fill.has_password ? '(그대로 두려면 비움)' : '', '', '', 'password');
  const $timeout = input('60', fill?.timeout ? String(fill.timeout) : '60', '응답을 기다리는 시간(초). 최대 3600');
  const $keep = check('비밀번호 저장', fill ? fill.has_password || !fill.user : true, '암호화해 이 PC에만 저장합니다. 끄면 접속할 때마다 묻습니다.');
  const $readOnly = check('읽기 전용', fill?.read_only, '조회가 아닌 요청(PUT·DELETE·_bulk 등)을 보내지 않습니다.');
  const $insecure = check('인증서 확인 안 함', fill?.insecure, '자체 서명 인증서를 쓰는 서버에만 켜세요.');
  const problem = make('div', 'form-problem');
  const $hint = make('div', 'os-hint');

  const drawHint = () => {
    const plain = /^http:/i.test($url.value.trim()) && $user.value.trim();
    $hint.textContent = plain ? 'http 주소는 비밀번호를 암호화하지 않고 보냅니다. 서버가 지원하면 https를 사용하세요.' : $insecure.input.checked ? '인증서를 확인하지 않으면 중간자 공격을 감지할 수 없습니다.' : '';
    $hint.hidden = !$hint.textContent;
  };

  const read = () => {
    problem.textContent = '';
    if (!$url.value.trim()) { problem.textContent = '서버 주소를 입력하세요.'; $url.focus(); return null; }
    const timeout = $timeout.value.trim() || '60';
    if (!/^\d{1,4}$/.test(timeout) || Number(timeout) < 1 || Number(timeout) > 3600) { problem.textContent = '응답 제한 시간은 1~3600초로 입력하세요.'; $timeout.focus(); return null; }
    return {
      id: fill?.id || null, name: $name.value, url: $url.value, user: $user.value, password: $password.value, forget_password: false,
      insecure: $insecure.input.checked, read_only: $readOnly.input.checked, timeout: Number(timeout),
    };
  };

  // ── 접속 테스트: 적은 그대로(저장하지 않고) 서버와 계정을 한 번 확인한다 ──
  const $result = make('div', 's3-test-result');
  $result.hidden = true;
  const $test = make('button', 's3-test', '접속 테스트');
  $test.title = '저장하지 않고 이 설정으로 접속해 봅니다';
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
      text = await invoke('os_conn_test', { input: conn });
    } catch (err) {
      ok = false;
      text = String(err);
    }
    testing = false;
    $test.disabled = false;
    $test.textContent = '접속 테스트';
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
    const once = $keep.input.checked ? null : conn.password;
    if (!$keep.input.checked) { conn.password = ''; conn.forget_password = true; }
    saving = true;
    try {
      const info = await invoke('os_conn_save', { input: conn });
      $password.value = '';
      if (form.isConnected) close();
      setStatus(`OpenSearch 접속 정보를 저장했습니다: ${labelOf(info)}`);
      done?.(info, thenConnect, once || null);
    } catch (err) {
      problem.textContent = String(err);
    } finally {
      saving = false;
    }
  };
  const go = make('button', 'ssh-go', '저장하고 접속');
  go.onclick = () => save(true);
  const only = make('button', '', '저장만');
  only.onclick = () => save(false);
  const buttons = make('div', 'ssh-buttons');
  buttons.append($test, go, only);
  const checks = make('div', 's3-checks');
  checks.append($keep.row, $readOnly.row, $insecure.row);
  const advanced = make('details', 'db-advanced');
  advanced.append(make('summary', '', '고급 설정'), row('응답 제한(초)', $timeout));
  const form = make('div', 'ssh-form db-form os-form');
  form.append(row('이름', $name), row('서버 주소', $url), row('사용자 이름', $user), row('비밀번호', $password), checks, $hint, advanced, $result, problem, buttons);
  form.addEventListener('keydown', (ev) => {
    if (ev.key === 'Enter' && ev.target.tagName === 'INPUT' && ev.target.type !== 'checkbox') { ev.preventDefault(); go.click(); }
  });
  const stale = () => { edits += 1; $result.hidden = true; drawHint(); };
  form.addEventListener('input', stale);
  form.addEventListener('change', stale);
  drawHint();
  const close = openPopup(editing ? `OpenSearch 접속 정보 편집 — ${labelOf(fill)}` : 'OpenSearch 접속 정보 추가', [
    form,
    make('p', 'note', '비밀번호는 Windows 계정으로 암호화해 이 PC에만 저장합니다. 주소나 사용자 이름을 수정하면 저장한 비밀번호는 삭제됩니다.'),
  ]);
  // 저장하지 않고 닫아도 칸에 적어 둔 비밀번호가 창 안에 남지 않게 지운다.
  const dialog = document.getElementById('popup');
  const wipe = () => {
    if (dialog.open && form.isConnected) { dialog.addEventListener('close', wipe, { once: true }); return; }
    $password.value = '';
  };
  dialog.addEventListener('close', wipe, { once: true });
  (editing ? $name : $url).focus();
}

// ───────────────────────── 값 다듬기 ─────────────────────────

const pad = (n) => String(n).padStart(2, '0');
const clock = (date) => `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
/** 시각(밀리초나 ISO 글) → `2026-12-25 09:30`(이 PC의 시간대). */
export function timeText(value) {
  if (value == null || value === '') return '';
  const date = new Date(/^\d+$/.test(String(value)) ? Number(value) : value);
  if (Number.isNaN(date.getTime())) return String(value);
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}
/** 걸린 시간(밀리초) → `1.2초`, `3분 5초`, `2일 4시간`. */
export function spanText(ms) {
  const n = Number(ms);
  if (ms == null || ms === '' || !Number.isFinite(n)) return '';
  if (n < 1000) return `${Math.round(n)}ms`;
  const s = n / 1000;
  if (s < 60) return `${s.toLocaleString('ko-KR', { maximumFractionDigits: 1 })}초`;
  const [d, h, m] = [Math.floor(s / 86400), Math.floor(s / 3600) % 24, Math.floor(s / 60) % 60];
  if (d) return `${count(d)}일${h ? ` ${h}시간` : ''}`;
  return h ? `${h}시간${m ? ` ${m}분` : ''}` : `${m}분${Math.floor(s % 60) ? ` ${Math.floor(s % 60)}초` : ''}`;
}
const num = (text) => (text == null || text === '' ? null : Number(text));

/** 상태 표시: 색만으로 가리지 않게 기호와 낱말을 함께 적는다. */
const HEALTH = { green: ['ok', '●'], yellow: ['warn', '▲'], red: ['bad', '✖'] };
const RANK = { red: 0, yellow: 1, green: 2 };
/** 사용률이 이 값을 넘으면 주의·위험으로 표시한다(디스크는 서버의 기본 기준 85·90%). */
const LIMITS = { cpu: [80, 95], heap: [75, 90], disk: [85, 90], ram: [101, 101] };

// ───────────────────────── 현황 화면들 ─────────────────────────
// 화면 하나: { id, label, reads: [{ path, show?, optional? }], build(answers, ui) → { tables | node } }
//   path — 읽는 경로, show — 화면에 적고 Dev Tools에 넣는 경로(사람이 읽기 좋은 꼴)
// 표: { title?, columns: [{ key, label, type?, limit?, tip? }], rows, sort?: [key, 방향], empty, open?(줄), only?: { label, test, on } }
//   type — text(기본)·count·bytes·percent·health·state·time·span·mono

const systemIndex = (row) => row.index.startsWith('.');

const VIEWS = [
  {
    id: 'overview', label: '개요',
    reads: [
      { path: '_cluster/health?level=indices', show: '_cluster/health' },
      { path: '_cluster/stats', optional: true },
      { path: '_cat/nodes?format=json&bytes=b&h=name,node.role,cluster_manager,master,cpu,heap.percent,ram.percent,disk.used_percent,disk.used,disk.total', show: '_cat/nodes?v', optional: true },
      { path: '_cluster/settings?flat_settings=true', optional: true },
      { path: '_cat/thread_pool?format=json&h=node_name,name,rejected,queue', show: '_cat/thread_pool?v', optional: true },
    ],
    build: buildOverview,
  },
  {
    id: 'nodes', label: '노드',
    reads: [{ path: '_cat/nodes?format=json&full_id=true&bytes=b&time=ms&h=id,name,ip,node.role,node.roles,cluster_manager,master,version,cpu,load_1m,heap.percent,heap.max,ram.percent,ram.max,disk.used_percent,disk.used,disk.total,uptime', show: '_cat/nodes?v' }],
    build: ([nodes], ui) => ({
      tables: [{
        columns: [
          { key: 'name', label: '이름' }, { key: 'lead', label: '클러스터 관리자', tip: '현재 클러스터 관리자 노드(cluster manager)' }, { key: 'ip', label: 'IP', type: 'mono' }, { key: 'roles', label: '역할' }, { key: 'version', label: '버전' },
          { key: 'cpu', label: 'CPU', type: 'percent', limit: 'cpu' }, { key: 'heap', label: 'JVM 힙', type: 'percent', limit: 'heap' }, { key: 'heapMax', label: '힙 크기', type: 'bytes' },
          { key: 'ram', label: '메모리', type: 'percent', limit: 'ram' }, { key: 'disk', label: '디스크', type: 'percent', limit: 'disk' }, { key: 'free', label: '디스크 여유', type: 'bytes' }, { key: 'load', label: '부하(1분)', type: 'count' }, { key: 'uptime', label: '가동 시간', type: 'span' },
        ],
        rows: nodes.map((n) => ({
          id: n.id, name: n.name, lead: (n.cluster_manager ?? n.master) === '*' ? '★' : '', ip: n.ip, roles: n['node.roles'] || n['node.role'] || '', version: n.version,
          cpu: num(n.cpu), heap: num(n['heap.percent']), heapMax: num(n['heap.max']), ram: num(n['ram.percent']), disk: num(n['disk.used_percent']),
          free: n['disk.total'] == null ? null : num(n['disk.total']) - num(n['disk.used']), load: num(n.load_1m), uptime: num(n.uptime),
        })),
        sort: ['name', 1],
        open: (row) => ui.detail(`노드 ${row.name}`, [
          ['통계', `_nodes/${enc(row.id || row.name)}/stats`], ['설정', `_nodes/${enc(row.id || row.name)}`], ['핫 스레드', `_nodes/${enc(row.id || row.name)}/hot_threads`],
        ]),
      }],
    }),
  },
  {
    id: 'indices', label: '인덱스',
    reads: [{ path: '_cat/indices?format=json&bytes=b&expand_wildcards=all&h=health,status,index,pri,rep,docs.count,docs.deleted,store.size,pri.store.size,creation.date', show: '_cat/indices?v&s=index' }],
    build: ([indices], ui) => ({
      tables: [{
        columns: [
          { key: 'health', label: '상태', type: 'health' }, { key: 'index', label: '이름' }, { key: 'status', label: '열림 여부' }, { key: 'pri', label: '기본 샤드', type: 'count' }, { key: 'rep', label: '복제본', type: 'count', tip: '기본 샤드마다 두는 복제본의 수' },
          { key: 'docs', label: '문서', type: 'count' }, { key: 'deleted', label: '삭제된 문서', type: 'count', tip: '삭제했지만 아직 디스크에 남아 있는 문서' }, { key: 'size', label: '크기', type: 'bytes' }, { key: 'priSize', label: '기본 샤드 크기', type: 'bytes' }, { key: 'created', label: '만든 날짜', type: 'time' },
        ],
        rows: indices.map((i) => ({
          health: i.health || '', index: i.index, status: i.status === 'close' ? '닫힘' : '열림', pri: num(i.pri), rep: num(i.rep), docs: num(i['docs.count']), deleted: num(i['docs.deleted']), size: num(i['store.size']), priSize: num(i['pri.store.size']), created: num(i['creation.date']),
        })),
        sort: ['index', 1],
        only: { label: '시스템 인덱스 포함', test: (row) => !systemIndex(row), off: true, note: '이름이 . 으로 시작하는 인덱스' },
        empty: '인덱스가 없습니다.',
        open: (row) => ui.index(row.index),
      }],
    }),
  },
  {
    id: 'shards', label: '샤드',
    reads: [{ path: '_cat/shards?format=json&bytes=b&h=index,shard,prirep,state,docs,store,node,unassigned.reason,unassigned.at', show: '_cat/shards?v&s=state,index' }],
    build: ([shards], ui) => ({
      tables: [{
        columns: [
          { key: 'state', label: '상태', type: 'state' }, { key: 'index', label: '인덱스' }, { key: 'shard', label: '번호', type: 'count' }, { key: 'kind', label: '종류' }, { key: 'docs', label: '문서', type: 'count' }, { key: 'size', label: '크기', type: 'bytes' }, { key: 'node', label: '노드' }, { key: 'why', label: '할당되지 않은 이유' }, { key: 'since', label: '발생 시각', type: 'time' },
        ],
        rows: shards.map((s) => ({
          state: s.state, index: s.index, shard: num(s.shard), kind: s.prirep === 'p' ? '기본' : '복제본', primary: s.prirep === 'p', docs: num(s.docs), size: num(s.store), node: s.node || '', why: REASONS[s['unassigned.reason']] || s['unassigned.reason'] || '', since: s['unassigned.at'],
        })),
        sort: ['state', 1],
        only: { label: '문제 있는 샤드만', test: (row) => row.state !== 'STARTED' },
        empty: '문제 있는 샤드가 없습니다.',
        open: (row) => (row.state === 'UNASSIGNED'
          ? ui.detail(`${row.index} ${row.shard}번 샤드(${row.kind})`, [['할당되지 않은 이유', '_cluster/allocation/explain', { body: JSON.stringify({ index: row.index, shard: row.shard, primary: row.primary }, null, 2) }]], explainNote)
          : ui.index(row.index)),
      }],
    }),
  },
  {
    id: 'disk', label: '디스크',
    reads: [{ path: '_cat/allocation?format=json&bytes=b', show: '_cat/allocation?v' }],
    build: ([rows]) => ({
      tables: [{
        columns: [
          { key: 'node', label: '노드' }, { key: 'shards', label: '샤드', type: 'count' }, { key: 'percent', label: '사용률', type: 'percent', limit: 'disk' }, { key: 'indices', label: '인덱스 사용량', type: 'bytes' }, { key: 'used', label: '사용', type: 'bytes' }, { key: 'free', label: '여유', type: 'bytes' }, { key: 'total', label: '전체', type: 'bytes' },
        ],
        rows: rows.map((r) => ({ node: r.node === 'UNASSIGNED' ? '(할당되지 않음)' : r.node, shards: num(r.shards), percent: num(r['disk.percent']), indices: num(r['disk.indices']), used: num(r['disk.used']), free: num(r['disk.avail']), total: num(r['disk.total']) })),
        sort: ['percent', -1],
      }],
      note: '기본 설정에서는 사용률이 85%를 넘으면 새 샤드를 할당하지 않고, 90%를 넘으면 샤드를 다른 노드로 이동하며, 95%를 넘으면 그 노드에 있는 인덱스의 쓰기를 차단합니다.',
    }),
  },
  {
    id: 'aliases', label: '별칭',
    reads: [{ path: '_cat/aliases?format=json', show: '_cat/aliases?v' }],
    build: ([rows], ui) => ({
      tables: [{
        columns: [{ key: 'alias', label: '별칭' }, { key: 'index', label: '인덱스' }, { key: 'write', label: '쓰기 인덱스' }, { key: 'filter', label: '필터' }, { key: 'routing', label: '라우팅' }],
        rows: rows.map((r) => ({ alias: r.alias, index: r.index, write: r.is_write_index === 'true' ? '예' : '', filter: r.filter === '*' ? '있음' : '', routing: [r['routing.index'], r['routing.search']].filter((v) => v && v !== '-').join(' / ') })),
        sort: ['alias', 1],
        only: { label: '시스템 별칭 포함', test: (row) => !row.alias.startsWith('.'), off: true },
        empty: '별칭이 없습니다.',
        open: (row) => ui.index(row.index),
      }],
    }),
  },
  {
    id: 'templates', label: '템플릿',
    reads: [{ path: '_cat/templates?format=json', show: '_cat/templates?v' }, { path: '_component_template', optional: true }],
    build: ([rows, parts], ui) => ({
      tables: [
        {
          title: '인덱스 템플릿',
          columns: [{ key: 'name', label: '이름' }, { key: 'patterns', label: '인덱스 패턴', type: 'mono' }, { key: 'order', label: '우선순위', type: 'count' }, { key: 'version', label: '버전' }, { key: 'composed', label: '구성 요소' }, { key: 'kind', label: '종류' }],
          // 옛 방식(_template)은 구성 요소 칸이 아예 비어 있고, 새 방식은 구성 요소가 없어도 `[]`다.
          rows: rows.map((r) => ({ kind: r.composed_of ? '' : '레거시', name: r.name, patterns: r.index_patterns, order: num(r.order), version: r.version || '', composed: String(r.composed_of || '').replace(/^\[|\]$/g, '') })),
          sort: ['name', 1],
          empty: '템플릿이 없습니다.',
          open: (row) => ui.detail(`템플릿 ${row.name}`, [['내용', `${row.kind ? '_template' : '_index_template'}/${enc(row.name)}`]]),
        },
        {
          title: '구성 요소 템플릿',
          columns: [{ key: 'name', label: '이름' }, { key: 'has', label: '포함 항목' }],
          rows: (parts?.component_templates || []).map((t) => ({ name: t.name, has: Object.keys(t.component_template?.template || {}).join(', ') })),
          sort: ['name', 1],
          empty: '구성 요소 템플릿이 없습니다.',
          open: (row) => ui.detail(`구성 요소 템플릿 ${row.name}`, [['내용', `_component_template/${enc(row.name)}`]]),
        },
      ],
    }),
  },
  {
    id: 'streams', label: '데이터 스트림',
    reads: [{ path: '_data_stream' }],
    build: ([answer], ui) => ({
      tables: [{
        columns: [{ key: 'health', label: '상태', type: 'health' }, { key: 'name', label: '이름' }, { key: 'field', label: '타임스탬프 필드', type: 'mono' }, { key: 'indices', label: '인덱스', type: 'count' }, { key: 'generation', label: '세대', type: 'count' }, { key: 'template', label: '템플릿' }],
        rows: (answer.data_streams || []).map((s) => ({ health: String(s.status || '').toLowerCase(), name: s.name, field: s.timestamp_field?.name || '', indices: s.indices?.length ?? null, generation: s.generation, template: s.template || '' })),
        sort: ['name', 1],
        empty: '데이터 스트림이 없습니다.',
        open: (row) => ui.detail(`데이터 스트림 ${row.name}`, [['내용', `_data_stream/${enc(row.name)}`], ['통계', `_data_stream/${enc(row.name)}/_stats`]]),
      }],
    }),
  },
  {
    id: 'tasks', label: '작업',
    reads: [{ path: '_tasks?detailed=true&group_by=none', show: '_tasks?detailed=true' }, { path: '_cluster/pending_tasks' }],
    build: ([running, pending], ui) => ({
      tables: [
        {
          title: '실행 중인 작업',
          columns: [{ key: 'action', label: '동작', type: 'mono' }, { key: 'what', label: '내용' }, { key: 'took', label: '걸린 시간', type: 'span' }, { key: 'began', label: '시작', type: 'time' }, { key: 'stop', label: '취소 가능' }, { key: 'id', label: 'ID', type: 'mono' }],
          // 이 화면이 목록을 읽느라 만든 작업은 뺀다.
          rows: (running.tasks || []).filter((t) => !t.action.startsWith('cluster:monitor/tasks/lists')).map((t) => ({ action: t.action, what: t.description || '', took: t.running_time_in_nanos / 1e6, began: t.start_time_in_millis, stop: t.cancellable ? '예' : '', id: `${t.node}:${t.id}` })),
          sort: ['took', -1],
          empty: '실행 중인 작업이 없습니다.',
          open: (row) => ui.detail(`작업 ${row.id}`, [['내용', `_tasks/${row.id}`]]),
        },
        {
          title: '대기 중인 클러스터 작업',
          columns: [{ key: 'order', label: '순서', type: 'count' }, { key: 'priority', label: '우선순위' }, { key: 'what', label: '내용' }, { key: 'waited', label: '기다린 시간', type: 'span' }],
          rows: (pending.tasks || []).map((t) => ({ order: t.insert_order, priority: t.priority, what: t.source, waited: t.time_in_queue_millis })),
          sort: ['waited', -1],
          empty: '대기 중인 작업이 없습니다.',
        },
      ],
    }),
  },
  {
    id: 'threads', label: '스레드 풀',
    reads: [{ path: '_cat/thread_pool?format=json&h=node_name,name,type,active,size,max,queue,queue_size,rejected,completed', show: '_cat/thread_pool?v&s=rejected:desc' }],
    build: ([rows]) => ({
      tables: [{
        columns: [{ key: 'node', label: '노드' }, { key: 'name', label: '이름', type: 'mono' }, { key: 'active', label: '활성', type: 'count' }, { key: 'size', label: '최대', type: 'count' }, { key: 'queue', label: '대기', type: 'count' }, { key: 'limit', label: '대기열 크기', type: 'count' }, { key: 'rejected', label: '거부', type: 'count', bad: true, tip: '대기열이 가득 차 거부된 요청 수(노드 시작 이후 누적)' }, { key: 'completed', label: '완료', type: 'count' }],
        rows: rows.map((r) => ({ node: r.node_name, name: r.name, active: num(r.active), size: num(r.size) ?? num(r.max), queue: num(r.queue), limit: num(r.queue_size) < 0 ? null : num(r.queue_size), rejected: num(r.rejected), completed: num(r.completed) })),
        sort: ['completed', -1],
        only: { label: '사용한 풀만', test: (row) => row.active + row.queue + row.rejected + row.completed > 0, on: true },
      }],
    }),
  },
  {
    id: 'recovery', label: '복구',
    reads: [{ path: '_cat/recovery?format=json&active_only=true&bytes=b&time=ms&h=index,shard,time,type,stage,source_node,target_node,files_percent,bytes_percent,bytes_total', show: '_cat/recovery?v&active_only=true' }],
    build: ([rows], ui) => ({
      tables: [{
        columns: [{ key: 'index', label: '인덱스' }, { key: 'shard', label: '샤드', type: 'count' }, { key: 'type', label: '종류' }, { key: 'stage', label: '단계' }, { key: 'percent', label: '진행', type: 'percent', limit: 'ram' }, { key: 'size', label: '크기', type: 'bytes' }, { key: 'from', label: '보내는 노드' }, { key: 'to', label: '받는 노드' }, { key: 'time', label: '걸린 시간', type: 'span' }],
        rows: rows.map((r) => ({ index: r.index, shard: num(r.shard), type: r.type, stage: r.stage, percent: num(String(r.bytes_percent || '').replace('%', '')), size: num(r.bytes_total), from: r.source_node === 'n/a' ? '' : r.source_node, to: r.target_node, time: num(r.time) })),
        sort: ['index', 1],
        empty: '진행 중인 복구가 없습니다.',
        open: (row) => ui.index(row.index),
      }],
    }),
  },
  {
    id: 'snapshots', label: '스냅샷',
    reads: [{ path: '_snapshot' }],
    build: ([repos], ui) => ({
      tables: [{
        title: '저장소',
        columns: [{ key: 'name', label: '이름' }, { key: 'type', label: '종류' }, { key: 'where', label: '위치', type: 'mono' }, { key: 'readonly', label: '읽기 전용' }],
        rows: Object.entries(repos).map(([name, r]) => ({ name, type: r.type, where: r.settings?.location || [r.settings?.bucket, r.settings?.base_path].filter(Boolean).join('/') || r.settings?.url || '', readonly: String(r.settings?.readonly) === 'true' ? '예' : '' })),
        sort: ['name', 1],
        empty: '스냅샷 저장소가 없습니다.',
        open: (row) => ui.go(snapshotsOf(row.name)),
      }],
      note: '저장소를 누르면 그 안의 스냅샷을 읽습니다.',
    }),
  },
  {
    id: 'pipelines', label: '파이프라인',
    reads: [{ path: '_ingest/pipeline', none: true }],
    build: ([list], ui) => ({
      tables: [{
        columns: [{ key: 'name', label: '이름' }, { key: 'what', label: '설명' }, { key: 'steps', label: '처리 단계' }],
        rows: Object.entries(list).map(([name, p]) => ({ name, what: p.description || '', steps: (p.processors || []).map((step) => Object.keys(step)[0]).join(' → ') })),
        sort: ['name', 1],
        empty: '수집 파이프라인이 없습니다.',
        open: (row) => ui.detail(`파이프라인 ${row.name}`, [['내용', `_ingest/pipeline/${enc(row.name)}`]]),
      }],
    }),
  },
  {
    id: 'ism', label: '인덱스 정책', opensearch: true,
    reads: [{ path: '_plugins/_ism/explain/*', show: '_plugins/_ism/explain' }, { path: '_plugins/_ism/policies?size=1000', optional: true }],
    build: ([managed, policies], ui) => ({
      tables: [
        {
          title: '정책이 적용된 인덱스',
          columns: [{ key: 'index', label: '인덱스' }, { key: 'policy', label: '정책' }, { key: 'state', label: '상태' }, { key: 'action', label: '동작' }, { key: 'info', label: '정보' }],
          rows: Object.entries(managed).filter(([, v]) => v && typeof v === 'object' && (v.policy_id || v['index.plugins.index_state_management.policy_id'])).map(([index, v]) => ({
            index, policy: v.policy_id || v['index.plugins.index_state_management.policy_id'], state: v.state?.name || '', action: v.action ? `${v.action.name}${v.action.failed ? ' (실패)' : ''}` : '', info: v.info?.message || '',
          })),
          sort: ['index', 1],
          empty: '정책이 적용된 인덱스가 없습니다.',
          open: (row) => ui.detail(`인덱스 정책 ${row.index}`, [['상태', `_plugins/_ism/explain/${enc(row.index)}`], ['정책', `_plugins/_ism/policies/${enc(row.policy)}`]]),
        },
        {
          title: '정책',
          columns: [{ key: 'name', label: '이름' }, { key: 'what', label: '설명' }, { key: 'states', label: '상태' }],
          rows: (policies?.policies || []).map((p) => ({ name: p._id, what: p.policy?.description || '', states: (p.policy?.states || []).map((s) => s.name).join(' → ') })),
          sort: ['name', 1],
          empty: '정책이 없습니다.',
          open: (row) => ui.detail(`정책 ${row.name}`, [['내용', `_plugins/_ism/policies/${enc(row.name)}`]]),
        },
      ],
      note: policies?.total_policies > (policies?.policies || []).length ? `정책 ${count(policies.total_policies)}개 가운데 ${count((policies.policies || []).length)}개만 표시합니다.` : '',
    }),
  },
  {
    id: 'settings', label: '클러스터 설정',
    reads: [{ path: '_cluster/settings?flat_settings=true' }],
    build: ([settings], ui) => ({
      tables: [{
        columns: [{ key: 'key', label: '이름', type: 'mono' }, { key: 'value', label: '값', type: 'mono' }, { key: 'kind', label: '종류', tip: '영구: 다시 시작해도 유지 · 임시: 클러스터 전체를 다시 시작하면 초기화' }],
        rows: ['persistent', 'transient'].flatMap((kind) => Object.entries(settings[kind] || {}).map(([key, value]) => ({ key, value: typeof value === 'string' ? value : JSON.stringify(value), kind: kind === 'persistent' ? '영구' : '임시' }))),
        sort: ['key', 1],
        empty: '기본값에서 바꾼 설정이 없습니다.',
      }],
      actions: [['기본값까지 보기', () => ui.detail('클러스터 설정(기본값 포함)', [['모두', '_cluster/settings?include_defaults=true&flat_settings=true']])]],
    }),
  },
  {
    id: 'plugins', label: '플러그인',
    reads: [{ path: '_cat/plugins?format=json', show: '_cat/plugins?v&s=component' }],
    build: ([rows]) => {
      const seen = new Map();
      for (const r of rows) {
        const key = `${r.component} ${r.version}`;
        if (!seen.has(key)) seen.set(key, { name: r.component, version: r.version, nodes: 0 });
        seen.get(key).nodes += 1;
      }
      return { tables: [{ columns: [{ key: 'name', label: '이름', type: 'mono' }, { key: 'version', label: '버전' }, { key: 'nodes', label: '노드 수', type: 'count' }], rows: [...seen.values()], sort: ['name', 1], empty: '플러그인이 없습니다.' }] };
    },
  },
  { id: 'hot', label: '핫 스레드', reads: [{ path: '_nodes/hot_threads', text: true }], build: ([text]) => ({ text }) },
  {
    id: 'me', label: '내 권한', opensearch: true,
    reads: [{ path: '_plugins/_security/authinfo' }],
    build: ([me]) => ({
      tables: [{
        columns: [{ key: 'key', label: '항목' }, { key: 'value', label: '값' }],
        rows: [['사용자', me.user_name], ['역할', (me.roles || []).join(', ')], ['백엔드 역할', (me.backend_roles || []).join(', ')], ['테넌트', Object.keys(me.tenants || {}).join(', ')]].map(([key, value]) => ({ key, value: value || '' })),
      }],
    }),
  },
];

/** 저장소 하나의 스냅샷 목록. */
const snapshotsOf = (repo) => ({
  id: `snapshots:${repo}`, label: `스냅샷 · ${repo}`, parent: 'snapshots',
  reads: [{ path: `_snapshot/${enc(repo)}/_all?ignore_unavailable=true`, show: `_cat/snapshots/${enc(repo)}?v&s=end_epoch:desc` }],
  build: ([answer], ui) => ({
    tables: [{
      columns: [{ key: 'name', label: '이름' }, { key: 'state', label: '상태', type: 'state' }, { key: 'began', label: '시작', type: 'time' }, { key: 'took', label: '걸린 시간', type: 'span' }, { key: 'indices', label: '인덱스', type: 'count' }, { key: 'failed', label: '실패한 샤드', type: 'count', bad: true }],
      rows: (answer.snapshots || []).map((s) => ({ name: s.snapshot, state: s.state, began: s.start_time_in_millis, took: s.duration_in_millis, indices: s.indices?.length ?? null, failed: s.shards?.failed ?? null })),
      sort: ['began', -1],
      empty: '스냅샷이 없습니다.',
      open: (row) => ui.detail(`스냅샷 ${row.name}`, [['내용', `_snapshot/${enc(repo)}/${enc(row.name)}`], ['상태', `_snapshot/${enc(repo)}/${enc(row.name)}/_status`]]),
    }],
  }),
});

/** 샤드가 배정되지 않은 까닭(서버의 코드) → 말. */
const REASONS = {
  INDEX_CREATED: '인덱스를 만든 뒤 아직 할당되지 않음', CLUSTER_RECOVERED: '클러스터 다시 시작', INDEX_REOPENED: '인덱스 다시 열기', REPLICA_ADDED: '복제본 추가', NODE_LEFT: '노드 이탈', ALLOCATION_FAILED: '할당 실패', REROUTE_CANCELLED: '할당 취소',
  REINITIALIZED: '다시 초기화', REALLOCATED_REPLICA: '더 나은 노드로 다시 할당', PRIMARY_FAILED: '기본 샤드 실패', NEW_INDEX_RESTORED: '스냅샷에서 복원', EXISTING_INDEX_RESTORED: '스냅샷에서 복원', DANGLING_INDEX_IMPORTED: '디스크에 남은 인덱스 가져옴', MANUAL_ALLOCATION: '수동 할당', INDEX_CLOSED: '인덱스를 닫음', FORCED_EMPTY_PRIMARY: '빈 기본 샤드 강제 할당',
};

/** 배정 설명(allocation/explain)에서 사람이 읽을 까닭만 뽑는다. */
export function explainNote(text) {
  try {
    const answer = JSON.parse(text);
    const seen = new Set();
    for (const node of answer.node_allocation_decisions || []) for (const decider of node.deciders || []) if (decider.decision !== 'YES') seen.add(`${node.node_name}: ${decider.explanation}`);
    return [answer.allocate_explanation, ...seen].filter(Boolean).slice(0, 12);
  } catch {
    return [];
  }
}

/** 개요에서 눈여겨볼 것들: [{ level: 'bad'|'warn', text, view?, label? }]. */
export function findProblems(health, stats, nodes, settings, pools) {
  const out = [];
  const byHealth = (color) => Object.entries(health.indices || {}).filter(([, index]) => index.status === color).map(([name]) => name);
  const list = (names) => `${names.slice(0, 5).join(', ')}${names.length > 5 ? ` 외 ${count(names.length - 5)}개` : ''}`;
  const red = byHealth('red');
  if (red.length) out.push({ level: 'bad', text: `기본 샤드가 없어 일부 문서를 읽거나 쓸 수 없는 인덱스: ${list(red)}`, view: 'shards', label: '샤드 보기' });
  else if (health.status === 'red') out.push({ level: 'bad', text: '기본 샤드가 할당되지 않았습니다.', view: 'shards', label: '샤드 보기' });
  const yellow = byHealth('yellow');
  if (yellow.length) {
    const alone = health.number_of_data_nodes === 1 ? ' 데이터 노드가 하나뿐이라 복제본을 할당할 노드가 없습니다.' : '';
    out.push({ level: 'warn', text: `일부 복제본이 할당되지 않은 인덱스: ${list(yellow)}.${alone}`, view: 'shards', label: '샤드 보기' });
  }
  if (health.relocating_shards || health.initializing_shards) out.push({ level: 'warn', text: `이동 중이거나 초기화 중인 샤드: ${count((health.relocating_shards || 0) + (health.initializing_shards || 0))}개`, view: 'recovery', label: '복구 보기' });
  if (health.number_of_pending_tasks > 0) out.push({ level: 'warn', text: `대기 중인 클러스터 작업: ${count(health.number_of_pending_tasks)}개`, view: 'tasks', label: '작업 보기' });
  for (const node of nodes || []) {
    const disk = num(node['disk.used_percent']);
    if (disk >= LIMITS.disk[0]) out.push({ level: disk >= LIMITS.disk[1] ? 'bad' : 'warn', text: `${node.name}의 디스크가 ${Math.round(disk)}% 찼습니다.${disk >= 85 ? ' 새 샤드를 할당하지 못할 수 있습니다.' : ''}`, view: 'disk', label: '디스크 보기' });
    const heap = num(node['heap.percent']);
    if (heap >= LIMITS.heap[1]) out.push({ level: 'bad', text: `${node.name}의 JVM 힙이 ${heap}% 찼습니다.`, view: 'nodes', label: '노드 보기' });
  }
  const flat = { ...settings?.persistent, ...settings?.transient };
  const on = (key) => String(flat[key]) === 'true';
  if (on('cluster.blocks.create_index')) out.push({ level: 'bad', text: '새 인덱스 만들기가 차단되어 있습니다(cluster.blocks.create_index). 디스크가 거의 차면 서버가 자동으로 차단합니다.', view: 'settings', label: '설정 보기' });
  if (on('cluster.blocks.read_only') || on('cluster.blocks.read_only_allow_delete')) out.push({ level: 'bad', text: '클러스터가 읽기 전용입니다(cluster.blocks.read_only).', view: 'settings', label: '설정 보기' });
  const allocation = flat['cluster.routing.allocation.enable'];
  if (allocation && allocation !== 'all') out.push({ level: 'warn', text: `샤드 할당이 제한되어 있습니다(cluster.routing.allocation.enable: ${allocation}).`, view: 'settings', label: '설정 보기' });
  const versions = stats?.nodes?.versions || [];
  if (versions.length > 1) out.push({ level: 'warn', text: `노드의 버전이 섞여 있습니다: ${versions.join(', ')}`, view: 'nodes', label: '노드 보기' });
  const rejected = (pools || []).filter((pool) => ['search', 'write', 'get'].includes(pool.name) && Number(pool.rejected) > 0);
  if (rejected.length) out.push({ level: 'warn', text: `대기열이 가득 차 거부된 요청이 있습니다: ${rejected.slice(0, 4).map((pool) => `${pool.node_name} ${pool.name} ${count(pool.rejected)}건`).join(', ')}`, view: 'threads', label: '스레드 풀 보기' });
  return out;
}

function buildOverview([health, stats, nodes, settings, pools], ui) {
  const { make } = api;
  const box = make('div', 'os-overview');
  const [cls, mark] = HEALTH[health.status] || ['', '?'];
  const head = make('div', `os-status ${cls}`);
  const words = { green: '모든 샤드가 할당되었습니다', yellow: '복제본 일부가 할당되지 않았습니다', red: '기본 샤드 일부가 할당되지 않았습니다' };
  head.append(make('span', 'os-status-mark', mark), make('b', '', health.status), make('span', 'os-status-text', words[health.status] || ''), make('span', 'os-status-name', health.cluster_name));
  const tiles = make('div', 'os-tiles');
  const tile = (label, value, note = '', view = '') => {
    const el = make(view ? 'button' : 'div', 'os-tile');
    el.append(make('span', 'os-tile-label', label), make('span', 'os-tile-value', value || '-'), make('span', 'os-tile-note', note));
    if (view) { el.title = `${VIEWS.find((one) => one.id === view)?.label} 보기`; el.onclick = () => ui.open(view); }
    tiles.append(el);
  };
  const jvm = stats?.nodes?.jvm?.mem;
  const fs = stats?.nodes?.fs;
  const share = (used, total) => (total > 0 ? `${Math.round((used / total) * 100)}%` : '');
  tile('노드', count(health.number_of_nodes), `데이터 노드 ${count(health.number_of_data_nodes)}`, 'nodes');
  tile('인덱스', count(stats?.indices?.count ?? Object.keys(health.indices || {}).length), '시스템 인덱스 포함', 'indices');
  tile('문서', count(stats?.indices?.docs?.count), stats?.indices?.docs?.deleted ? `삭제된 문서 ${count(stats.indices.docs.deleted)}` : '', 'indices');
  tile('저장 크기', bytesText(stats?.indices?.store?.size_in_bytes ?? NaN), '복제본 포함', 'disk');
  tile('샤드', count(health.active_shards), health.unassigned_shards ? `할당 안 됨 ${count(health.unassigned_shards)}` : '모두 할당됨', 'shards');
  if (jvm) tile('JVM 힙', share(jvm.heap_used_in_bytes, jvm.heap_max_in_bytes), `${bytesText(jvm.heap_used_in_bytes)} / ${bytesText(jvm.heap_max_in_bytes)}`, 'nodes');
  if (fs?.total_in_bytes) tile('디스크', share(fs.total_in_bytes - fs.available_in_bytes, fs.total_in_bytes), `여유 ${bytesText(fs.available_in_bytes)}`, 'disk');
  tile('대기 작업', count(health.number_of_pending_tasks) || '0', '', 'tasks');

  const problems = findProblems(health, stats, nodes, settings, pools);
  const care = make('div', 'os-care');
  care.append(make('h3', '', '확인할 항목'));
  if (!problems.length) care.append(make('div', 'os-care-none', '✔ 눈에 띄는 문제가 없습니다.'));
  for (const problem of problems) {
    const line = make('div', `os-care-line ${problem.level}`);
    line.append(make('span', 'os-care-mark', problem.level === 'bad' ? '✖' : '▲'), make('span', 'os-care-text', problem.text));
    if (problem.view) {
      const go = make('button', '', problem.label);
      go.onclick = () => ui.open(problem.view, problem.view === 'shards' ? { only: true } : {});
      line.append(go);
    }
    care.append(line);
  }
  box.append(head, tiles, care);
  const tables = nodes?.length ? [{
    title: '노드',
    columns: [{ key: 'name', label: '이름' }, { key: 'cpu', label: 'CPU', type: 'percent', limit: 'cpu' }, { key: 'heap', label: 'JVM 힙', type: 'percent', limit: 'heap' }, { key: 'ram', label: '메모리', type: 'percent', limit: 'ram' }, { key: 'disk', label: '디스크', type: 'percent', limit: 'disk' }],
    rows: nodes.map((n) => ({ name: n.name, cpu: num(n.cpu), heap: num(n['heap.percent']), ram: num(n['ram.percent']), disk: num(n['disk.used_percent']) })),
    sort: ['name', 1],
  }] : [];
  return { node: box, tables, plain: true };
}

// ───────────────────────── 표 ─────────────────────────

const STATES = { STARTED: ['', ''], UNASSIGNED: ['bad', '✖ '], INITIALIZING: ['warn', '◌ '], RELOCATING: ['warn', '⇄ '], SUCCESS: ['ok', '● '], PARTIAL: ['warn', '▲ '], FAILED: ['bad', '✖ '], IN_PROGRESS: ['warn', '◌ '] };
const STATE_NAMES = { STARTED: '정상', UNASSIGNED: '할당 안 됨', INITIALIZING: '초기화 중', RELOCATING: '이동 중', SUCCESS: '성공', PARTIAL: '일부 실패', FAILED: '실패', IN_PROGRESS: '진행 중' };
const STATE_RANK = { FAILED: 0, UNASSIGNED: 0, PARTIAL: 1, INITIALIZING: 1, RELOCATING: 2, IN_PROGRESS: 2, STARTED: 3, SUCCESS: 3 };
const NUMERIC = new Set(['count', 'bytes', 'percent', 'span']);

function cellText(column, value) {
  if (value == null || value === '') return '';
  switch (column.type) {
    case 'count': return count(value);
    case 'bytes': return bytesText(value);
    case 'percent': return `${Math.round(value)}%`;
    case 'time': return timeText(value);
    case 'span': return spanText(value);
    case 'state': return STATE_NAMES[value] || value;
    default: return String(value);
  }
}

function drawCell(column, value) {
  const { make } = api;
  const text = cellText(column, value);
  const td = make('td', NUMERIC.has(column.type) ? 'num' : column.type === 'mono' ? 'os-mono' : '');
  if (column.type === 'percent' && text) {
    const [warn, bad] = LIMITS[column.limit] || [101, 101];
    const level = value >= bad ? 'bad' : value >= warn ? 'warn' : '';
    const meter = make('span', `os-meter ${level}`);
    const bar = make('span', 'os-meter-bar');
    bar.style.width = `${Math.min(100, Math.max(0, value))}%`;
    const track = make('span', 'os-meter-track');
    track.append(bar);
    meter.append(track, make('span', 'os-meter-text', `${level ? '▲ ' : ''}${text}`));
    td.append(meter);
  } else if (column.type === 'health' && text) {
    const [cls, mark] = HEALTH[value] || ['', ''];
    td.append(make('span', `os-chip ${cls}`, `${mark} ${text}`));
  } else if (column.type === 'state' && text) {
    const [cls, mark] = STATES[value] || ['', ''];
    td.append(make('span', cls ? `os-chip ${cls}` : '', `${mark}${text}`));
    td.title = value;
  } else {
    td.textContent = text;
    if (column.bad && Number(value) > 0) { td.classList.add('os-bad'); td.textContent = `▲ ${text}`; }
    if (text.length > 40) td.title = text;
  }
  return td;
}

const sortKey = (column, value) => (column.type === 'health' ? RANK[value] ?? 3 : column.type === 'state' ? STATE_RANK[value] ?? 1 : column.type === 'time' && value ? new Date(/^\d+$/.test(String(value)) ? Number(value) : value).getTime() : value);

/** 표 하나를 만든다: 제목을 누르면 정렬, `needle`로 거르기, 500줄씩 그리기. */
function buildTable(spec, view) {
  const { make } = api;
  const root = make('div', 'os-table');
  const head = make('div', 'os-table-head');
  const $count = make('span', 'os-table-count', '');
  if (spec.title) head.append(make('h3', '', spec.title));
  head.append($count);
  let only = view.only ?? !!spec.only?.on;
  if (spec.only) {
    const label = make('label', 's3-check');
    const box = make('input');
    Object.assign(box, { type: 'checkbox', checked: only });
    if (spec.only.note) label.title = spec.only.note;
    label.append(box, make('span', '', spec.only.label));
    box.onchange = () => { only = box.checked; view.keepOnly(only); limit = PAGE; draw(); };
    head.append(label);
  }
  const table = make('table', 'tbl os-tbl');
  const $head = make('tr');
  const $body = make('tbody');
  const thead = make('thead');
  thead.append($head);
  table.append(thead, $body);
  const $more = make('button', 'os-more', '');
  $more.onclick = () => { limit += PAGE; draw(); };
  const $empty = make('div', 'os-empty', '');
  let [sort, dir] = spec.sort || [null, 1];
  let limit = PAGE;
  let needle = '';

  /** 줄마다 거를 글(보이는 글과 원래 값). 처음 거를 때 한 번 만든다. */
  const texts = new Map();
  const textOf = (row) => {
    let text = texts.get(row);
    if (text === undefined) {
      text = spec.columns.map((column) => { const value = row[column.key]; return value == null || value === '' ? '' : `${cellText(column, value)}\n${value}`; }).join('\n').toLowerCase();
      texts.set(row, text);
    }
    return text;
  };
  /** 정렬한 줄들. 정렬 기준이 바뀔 때만 다시 만든다(거르기는 순서를 바꾸지 않는다). */
  let ordered = null;
  let orderedBy = '';
  const sortedRows = () => {
    const column = spec.columns.find((one) => one.key === sort);
    if (!column) return spec.rows;
    if (orderedBy === `${sort}:${dir}`) return ordered;
    const numeric = NUMERIC.has(column.type) || ['health', 'state', 'time'].includes(column.type);
    ordered = spec.rows.map((row) => { const key = sortKey(column, row[sort]); return { row, key: numeric || key == null ? key : String(key) }; }).sort((a, b) => {
      const [noA, noB] = [a.key == null || a.key === '', b.key == null || b.key === ''];
      if (noA || noB) return noA - noB; // 빈 값은 늘 뒤에
      return (numeric ? a.key - b.key : COLLATOR.compare(a.key, b.key)) * dir;
    }).map((one) => one.row);
    orderedBy = `${sort}:${dir}`;
    return ordered;
  };

  for (const column of spec.columns) {
    const th = make('th', NUMERIC.has(column.type) ? 'num' : '');
    if (column.tip) th.title = column.tip;
    th.onclick = () => {
      if (sort === column.key) dir = -dir; else { sort = column.key; dir = NUMERIC.has(column.type) ? -1 : 1; }
      draw();
    };
    $head.append(th);
  }

  function draw() {
    // 거르는 체크 상자: `off`면 "포함"(끄면 거른다), 아니면 "~만"(켜면 거른다).
    const keep = spec.only && (spec.only.off ? !only : only) ? spec.only.test : null;
    const rows = sortedRows().filter((row) => (!keep || keep(row)) && (!needle || textOf(row).includes(needle)));
    spec.columns.forEach((one, at) => {
      const th = $head.children[at];
      th.replaceChildren(one.label, ...(one.key === sort ? [make('span', 'tbl-sort', dir > 0 ? '▲' : '▼')] : []));
    });
    $body.replaceChildren(...rows.slice(0, limit).map((row) => {
      const tr = make('tr', spec.open ? 'os-open' : '');
      tr.append(...spec.columns.map((one) => drawCell(one, row[one.key])));
      if (spec.open) {
        tr.tabIndex = 0;
        const open = () => { if (!String(getSelection())) spec.open(row); };
        tr.onclick = open;
        tr.onkeydown = (ev) => { if (ev.key === 'Enter' && !ev.ctrlKey) { ev.preventDefault(); spec.open(row); } };
      }
      return tr;
    }));
    $count.textContent = rows.length === spec.rows.length ? `${count(rows.length)}개` : `${count(rows.length)}개 (전체 ${count(spec.rows.length)}개)`;
    $more.hidden = rows.length <= limit;
    $more.textContent = `더 보기 (${count(rows.length - limit)}개 남음)`;
    table.hidden = !rows.length;
    $empty.hidden = !!rows.length;
    $empty.textContent = needle ? '필터에 맞는 항목이 없습니다.' : spec.empty || '표시할 항목이 없습니다.';
  }
  root.append(head, table, $empty, $more);
  draw();
  return { root, filter: (text) => { needle = text.trim().toLowerCase(); limit = PAGE; draw(); } };
}

// ───────────────────────── 항목 ─────────────────────────

export function createOpensearch(item, host, saved = {}, onChange = () => {}) {
  const { invoke, make, setStatus, showMenu } = api;
  /** 고른 접속 정보. 아직 고르지 않았으면 null. */
  let conn = typeof saved.conn === 'string' && saved.conn ? { id: saved.conn, name: typeof saved.name === 'string' ? saved.name : '', url: '' } : null;
  let known = [];
  let knownLoaded = false;
  let knownError = '';
  let handle = null;              // 접속해 있으면 접속 번호
  let session = null;             // 접속했을 때 받은 것 { info, product, note }
  let connecting = null;          // 접속하는 중이면 그 시도. 그만두면 null로 바꾸고, 늦게 온 접속은 끊는다
  let gateProblem = '';
  let disposed = false;
  let tickets = 0;
  let shown = VIEWS.some((view) => view.id === saved.view) || saved.view === 'console' ? saved.view : 'overview';
  let page = null;                // 보고 있는 현황 화면(접속한 뒤)
  let loading = 0;                // 읽을 때마다 하나씩 는다: 늦게 온 답을 버린다
  let busy = false;
  let filter = '';
  let filterTimer = 0;
  let tables = [];
  /** 화면마다 켜 둔 거르기(다시 읽어도 그대로 둔다). */
  const onlyOf = new Map();

  const button = (label, tip, action, cls = '') => {
    const b = make('button', cls, label);
    b.title = tip;
    b.onclick = action;
    return b;
  };
  const connected = () => handle != null;
  const title = () => (conn ? labelOf(session?.info || conn) : 'OpenSearch');

  // ── 화면 뼈대 ──
  const $conn = button('', '접속 정보 · 접속 끊기', (ev) => connMenu(ev), 'db-conn');
  const $readOnly = make('span', 'os-readonly', '읽기 전용');
  const $server = make('span', 'db-server', '');
  const $reconnect = button('다시 접속', '접속을 끊고 새로 접속', () => reconnect());
  const $disconnect = button('접속 끊기', '접속을 끊음', () => disconnect());
  const bar = make('div', 'doc-bar os-bar');
  bar.append($conn, $readOnly, $server, make('span', 'db-gap'), $reconnect, $disconnect);

  const $gate = make('div', 's3-gate');
  $gate.tabIndex = -1;

  const $nav = make('div', 'os-nav');
  const navButtons = new Map();
  const $views = make('div', 'os-views');
  const $page = make('div', 'os-page');
  $page.tabIndex = -1;
  const $consoleHost = make('div', 'os-console-host');
  $views.append($page, $consoleHost);
  const $main = make('div', 'os-main');
  $main.append($nav, $views);
  const root = make('div', 'doc os');
  root.append(bar, $gate, $main);
  host.append(root);

  /** 요청 하나를 보낸다. 위험한 요청이면(`ask`) 사용자에게 확인받고, 그만두면 null. */
  async function send(method, path, body = '', { pretty = false, ask = false, onTicket = null } = {}) {
    const own = handle;
    if (own == null) throw '접속하지 않았습니다.';
    const post = (confirmed) => {
      const ticket = (tickets += 1);
      onTicket?.(ticket);
      return invoke('os_request', { handle: own, ticket, method, path, body, pretty, confirmed });
    };
    let reply = await post(false);
    if (reply.state === 'ask') {
      if (!ask || !confirm(`${reply.why}\n\n${method} ${path}\n접속: ${title()}\n\n보낼까요?`)) return null;
      reply = await post(true);
    }
    return reply;
  }

  const devtools = createConsole($consoleHost, {
    make, setStatus, showMenu, invoke, send, connected,
    cancel: (ticket) => { if (connected()) invoke('os_cancel', { handle, ticket }).catch(() => {}); },
    url: (path) => invoke('os_url', { handle, path }),
    info: () => session?.info || {},
  }, saved, () => { onChange(); drawBar(); });

  // ───────────────────────── 접속 ─────────────────────────

  async function loadKnown() {
    try {
      known = await invoke('os_conns');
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
    const exists = conn && known.some((other) => other.id === conn.id);
    if (!knownLoaded) {
      box.append(make('div', 'empty-hint', '접속 정보를 읽는 중…'));
    } else if (exists) {
      box.append(make('div', 'empty-title', `⌕ ${labelOf(conn)}`), make('div', 'empty-hint', `${placeText(conn)}${conn.read_only ? ' · 읽기 전용' : ''}${conn.insecure ? ' · 인증서 확인 안 함' : ''}`));
      const row = make('div', 'empty-actions');
      let password = null;
      const go = make('button', 's3-go', connecting ? '접속 중…' : '접속');
      go.disabled = !!connecting;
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
        button('접속 정보 편집…', '', () => { giveUp(); showOsConnForm(conn, afterForm); }),
        button('다른 접속 정보…', '', () => { giveUp(); conn = null; gateProblem = ''; drawGate(); drawBar(); onChange(); loadKnown(); }),
      );
      box.append(others, make('div', 'empty-hint s3-quiet', '[접속]을 누를 때만 서버에 연결합니다.'));
    } else {
      box.append(make('div', 'empty-title', 'OpenSearch'), make('div', 'empty-hint', conn ? '접속 정보가 삭제되었습니다. 다른 접속 정보를 선택하세요.' : '접속할 서버를 선택하세요.'));
      if (knownError) box.append(make('div', 's3-problem', knownError));
      const list = make('div', 's3-conns');
      for (const other of known) {
        const line = make('div', 'row');
        const use = make('button', 'row-title', `⌕ ${labelOf(other)}`);
        use.append(make('span', 'template-summary', `${placeText(other)}${other.read_only ? ' · 읽기 전용' : ''}${asksPassword(other) ? ' · 비밀번호 입력 필요' : ''}`));
        use.title = placeText(other);
        use.onclick = () => { conn = other; gateProblem = ''; onChange(); drawBar(); if (!asksPassword(other)) connect(null); else { drawGate(); $gate.querySelector('input')?.focus(); } };
        const edit = make('button', 'close', '✎');
        edit.title = '편집';
        edit.onclick = () => showOsConnForm(other, (info, thenConnect, once) => { if (thenConnect) afterForm(info, thenConnect, once); else loadKnown(); });
        const remove = make('button', 'close', '×');
        remove.title = '삭제';
        remove.onclick = async () => {
          if (!confirm(`OpenSearch 접속 정보 "${labelOf(other)}"을(를) 삭제할까요?\n저장한 비밀번호도 함께 삭제합니다(서버의 내용은 그대로입니다).`)) return;
          await invoke('os_conn_remove', { id: other.id }).catch((err) => setStatus(String(err)));
          loadKnown();
        };
        line.append(use, edit, remove);
        list.append(line);
      }
      const row = make('div', 'empty-actions');
      row.append(button('+ 접속 정보 추가…', '', () => showOsConnForm(null, afterForm)));
      const io = make('div', 'empty-actions');
      const give = button('내보내기…', 'OpenSearch 접속 정보를 암호화해 내보내기(파일이나 텍스트)', () => exportConnections('opensearch'));
      give.disabled = !known.length;
      io.append(button('가져오기…', '암호화된 파일(또는 텍스트)과 토큰으로 OpenSearch 접속 정보 가져오기', () => importConnections('opensearch')), give);
      box.append(list, row, io);
    }
    $gate.replaceChildren(box);
  }

  /** 접속하는 중에 다른 접속 정보를 고르거나 고치면 그 접속은 그만둔다(고른 것과 다른 서버에 접속되지 않게). */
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
      const made = await invoke('os_connect', { id: conn.id, password });
      if (disposed || connecting !== own) { invoke('os_disconnect', { handle: made.handle }).catch(() => {}); return false; }
      handle = made.handle;
      session = made;
      conn = made.info;
      devtools.forget();
      setStatus(`OpenSearch에 접속했습니다: ${productText()}${made.note ? ` — ${made.note}` : ''}`);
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
    drawNav();
    open(shown);
    return true;
  }

  function dropSession() {
    handle = null;
    session = null;
    page = null;
    loading += 1;
    busy = false;
    tables = [];
    $page.replaceChildren();
    devtools.forget();
    devtools.refresh();
    drawGate();
    drawBar();
    onChange();
  }

  async function disconnect() {
    if (!connected()) return;
    const own = handle;
    dropSession();
    await invoke('os_disconnect', { handle: own }).catch(() => {});
    setStatus('OpenSearch 접속을 끊었습니다.');
  }

  async function reconnect() {
    if (!connected() || connecting) return false;
    await disconnect();
    if (disposed || !conn) return false;
    if (asksPassword(conn)) {
      setStatus('비밀번호를 입력하고 [접속]을 누르세요.');
      $gate.querySelector('input')?.focus();
      return false;
    }
    return connect(null);
  }

  const productText = () => (session ? [session.product.name, session.product.version].filter(Boolean).join(' ') : '');

  function drawBar() {
    const on = connected();
    $conn.textContent = conn ? `${title()} ▾` : '접속 정보 ▾';
    $reconnect.hidden = !on;
    $disconnect.hidden = !on;
    $readOnly.hidden = !on || !session.info.read_only;
    $server.textContent = on ? [productText(), session.product.cluster].filter(Boolean).join(' · ') : '';
    $server.title = on ? `${session.info.url}${session.info.user ? `\n사용자 ${session.info.user}` : ''}${session.info.insecure ? '\n인증서 확인 안 함' : ''}${session.note ? `\n${session.note}` : ''}` : '';
    devtools.refresh();
  }

  function connMenu(ev) {
    const items = [];
    if (connected()) {
      items.push({ caption: `${productText()} · ${session.info.url}` }, { label: '접속 끊기', action: () => disconnect() }, { label: '다시 접속', action: () => reconnect() });
    } else if (conn) {
      items.push({ label: '접속 정보 편집…', action: () => { giveUp(); showOsConnForm(conn, afterForm); } });
    }
    items.push({ label: '+ 접속 정보 추가…', action: () => showOsConnForm(null, (info, thenConnect, once) => { if (!connected()) afterForm(info, thenConnect, once); }) });
    showMenu(ev, items);
  }

  // ───────────────────────── 현황 ─────────────────────────

  /** OpenSearch에만 있는 화면은 Elasticsearch에 접속했을 때 보이지 않는다. */
  const usable = (view) => !view.opensearch || session?.product.name !== 'Elasticsearch';

  function drawNav() {
    navButtons.clear();
    const add = (id, label) => {
      const b = make('button', 'os-nav-button', label);
      b.onclick = () => open(id);
      navButtons.set(id, b);
      return b;
    };
    $nav.replaceChildren(add('console', 'Dev Tools'), make('div', 'os-nav-title', '현황'), ...VIEWS.filter(usable).map((view) => add(view.id, view.label)));
  }

  /** 왼쪽의 버튼을 누른 것: Dev Tools를 열거나 현황을 읽는다. */
  function open(id, { only } = {}) {
    if (!connected()) return;
    if (id !== 'console' && !VIEWS.some((view) => view.id === id && usable(view))) id = 'overview';
    if (shown === 'console' && id !== 'console') holdConsole();
    shown = id;
    if (only !== undefined) onlyOf.set(`${id}:0`, only);
    for (const [key, b] of navButtons) b.classList.toggle('on', key === id);
    navButtons.get(id)?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    $consoleHost.hidden = id !== 'console';
    $page.hidden = id === 'console';
    onChange();
    if (id === 'console') { loading += 1; busy = false; page = null; resync(); devtools.focus(); return; }
    filter = '';
    go(VIEWS.find((view) => view.id === id));
  }

  /** 현황 화면 하나를 읽어 보여 준다. */
  async function go(view) {
    if (busy && page === view) return; // 이미 읽고 있다: 같은 요청을 겹쳐 보내지 않는다.
    page = view;
    const own = (loading += 1);
    busy = true;
    const got = [];
    drawPage(null);
    const results = await Promise.all(view.reads.map((read) => send('GET', read.path).then((reply) => ({ reply }), (err) => ({ err: String(err) }))));
    if (disposed || own !== loading || !connected()) return;
    busy = false;
    let problem = null;
    view.reads.forEach((read, at) => {
      const { reply, err } = results[at];
      let value = null;
      // 파이프라인이 하나도 없으면 서버는 404와 빈 객체로 답한다: 오류가 아니라 빈 목록이다.
      const empty = read.none && reply?.status === 404 && reply.text.trim() === '{}';
      if (reply && (reply.status < 400 || empty) && !reply.cut) {
        if (read.text) value = reply.text;
        else try { value = JSON.parse(reply.text); } catch { /* 아래에서 알린다 */ }
      }
      got.push(value);
      if (value === null && !read.optional && !problem) problem = { read, text: failText(reply, err) };
    });
    let built = null;
    if (!problem) {
      try {
        built = view.build(got, ui);
      } catch (err) {
        problem = { read: view.reads[0], text: `서버의 응답을 읽지 못했습니다: ${err.message || err}` };
      }
    }
    try {
      drawPage(problem ? { problem } : { built });
    } catch (err) {
      drawPage({ problem: { read: view.reads[0], text: `서버의 응답을 읽지 못했습니다: ${err.message || err}` } });
    }
  }

  function failText(reply, err) {
    if (!reply) return err;
    if (reply.cut) return '응답이 너무 커서 표로 표시할 수 없습니다(16MB까지). Dev Tools에서 범위를 좁혀 보내세요.';
    if (reply.status === 403) return `이 계정에는 볼 권한이 없습니다(HTTP 403)${reply.error ? `\n${reply.error}` : ''}`;
    if (reply.status >= 400) return `HTTP ${reply.status} ${reply.reason}${reply.error ? `\n${reply.error}` : ''}`;
    return '서버의 응답을 읽지 못했습니다.';
  }

  /** 화면의 머리(이름, 필터, 새로 고침, 읽은 때, 보낸 요청)와 내용을 그린다. `result`가 없으면 읽는 중이다. */
  function drawPage(result) {
    detailViewer?.destroy();
    detailViewer = null;
    tables = [];
    const head = make('div', 'os-page-head');
    if (page.parent) head.append(button('←', '뒤로', () => open(page.parent)));
    head.append(make('h2', '', page.label));
    const body = make('div', 'os-page-body');
    const refresh = button(busy ? '읽는 중…' : '새로 고침', 'F5', () => reload());
    refresh.disabled = busy;
    const built = result?.built;
    if (built?.tables?.length && !built.plain) {
      const find = make('input', 'tbl-filter');
      Object.assign(find, { placeholder: '필터', spellcheck: false, autocomplete: 'off', value: filter });
      // 글자를 잇달아 칠 때는 멈춘 뒤에 한 번만 거른다.
      find.oninput = () => {
        filter = find.value;
        clearTimeout(filterTimer);
        filterTimer = setTimeout(() => { for (const table of tables) table.filter(filter); }, 120);
      };
      head.append(find);
    }
    head.append(refresh);
    for (const [label, action] of built?.actions || []) head.append(button(label, '', action));
    if (result) head.append(make('span', 'os-page-time', `${clock(new Date())}에 읽음`));
    const asked = make('div', 'os-asked');
    for (const read of page.reads) {
      const path = read.show || read.path;
      const b = make('button', 'os-asked-link', `GET ${path}`);
      b.title = 'Dev Tools에 넣기';
      b.onclick = () => toConsole(`GET ${path}`);
      asked.append(b);
    }
    if (!result) body.append(make('div', 'os-empty', '읽는 중…'));
    else if (result.problem) body.append(make('div', 'os-problem', result.problem.text));
    else {
      if (built.node) body.append(built.node);
      (built.tables || []).forEach((spec, at) => {
        const key = `${page.id}:${at}`;
        const table = buildTable(spec, { only: onlyOf.get(key), keepOnly: (on) => onlyOf.set(key, on) });
        tables.push(table);
        body.append(table.root);
        if (filter) table.filter(filter);
      });
      if (built.note) body.append(make('div', 'os-note', built.note));
      if (built.text != null) {
        body.classList.add('fill');
        const box = make('div', 'os-cm');
        body.append(box);
        detailViewer = createViewer(box);
        detailViewer.set(built.text, false);
      }
    }
    $page.replaceChildren(head, body, asked);
  }

  const reload = () => { if (!connected()) return; if (page?.again) page.again(); else if (page) go(page); };

  /** 요청을 Dev Tools에 넣고 그리로 간다(보내지는 않는다). */
  function toConsole(text) {
    open('console');
    devtools.put(text);
  }

  // ── 자세히 보기: 버튼마다 요청 하나, 답은 읽기 전용 편집기로 ──
  let detailViewer = null;

  /** `requests`: [[버튼 이름, 경로, { body }]]. `noteOf(답)`이 있으면 그 글들을 위에 보인다. */
  function detail(name, requests, noteOf = null) {
    const back = page?.detailOf || page;
    detailViewer?.destroy();
    let current = requests[0];
    const head = make('div', 'os-page-head');
    const picks = make('div', 'os-picks');
    const $time = make('span', 'os-page-time', '');
    const notes = make('div', 'os-warnings');
    notes.hidden = true;
    const box = make('div', 'os-cm');
    const body = make('div', 'os-page-body fill');
    body.append(notes, box);
    const viewer = createViewer(box);
    detailViewer = viewer;
    const method = (request) => (request[2]?.body ? 'POST' : 'GET');
    let reading = null;
    const show = async (request) => {
      if (reading === request) return; // 이미 읽고 있다.
      current = reading = request;
      for (const [at, b] of [...picks.children].entries()) b.classList.toggle('on', requests[at] === request);
      const own = (loading += 1);
      $time.textContent = '읽는 중…';
      const { reply, err } = await send(method(request), request[1], request[2]?.body || '', { pretty: true }).then((answer) => ({ reply: answer }), (e) => ({ err: String(e) }));
      if (disposed || own !== loading) return;
      reading = null;
      const bad = !reply || reply.status >= 400;
      viewer.set(reply?.text || err || '', !!reply?.json);
      const lines = bad ? [failText(reply, err)] : noteOf ? noteOf(reply.text) : [];
      notes.hidden = !lines.length;
      notes.replaceChildren(...lines.map((line) => make('div', '', line)));
      $time.textContent = reply ? `${reply.status} · ${count(reply.ms)}ms · ${bytesText(reply.size)}${reply.cut ? ' · 앞의 16MB만' : ''}` : '';
    };
    for (const request of requests) picks.append(button(request[0], `${method(request)} ${request[1]}`, () => show(request)));
    head.append(
      button('←', '뒤로', () => { if (back) go(back); }), make('h2', '', name), picks,
      button('새로 고침', 'F5', () => show(current)),
      button('Dev Tools에 넣기', '이 요청을 Dev Tools에 넣기', () => toConsole(`${method(current)} ${current[1]}${current[2]?.body ? `\n${current[2].body}` : ''}`)),
      $time,
    );
    page = { ...back, detailOf: back, again: () => show(current) };
    $page.replaceChildren(head, body);
    show(current);
  }

  const ui = {
    open, detail, go,
    /** 인덱스 하나를 자세히. */
    index: (name) => detail(`인덱스 ${name}`, [
      ['매핑', `${enc(name)}/_mapping`], ['설정', `${enc(name)}/_settings?flat_settings=true`], ['별칭', `${enc(name)}/_alias`], ['통계', `${enc(name)}/_stats`], ['세그먼트', `_cat/segments/${enc(name)}?v`], ['문서 20개', `${enc(name)}/_search?size=20`],
    ]),
  };

  root.addEventListener('keydown', (ev) => {
    // 편집기 밖(답 창 등)에서 누른 Ctrl+Enter도 보내기다. 누르고 있어서 되풀이되는 것은 보내지 않는다.
    if (ev.key === 'Enter' && ev.ctrlKey && !ev.defaultPrevented && !ev.isComposing && connected() && shown === 'console') { ev.preventDefault(); if (!ev.repeat) devtools.run(); }
  });

  // ── 보던 자리 ──
  // 창을 떼었다 붙이면(다른 항목을 보다 돌아오면) 스크롤이 맨 위로 돌아간다. 가려지기 전에 자리를 적어 두었다가 다시 보일 때 되돌린다.
  const held = new Map(); // 스크롤하는 칸 → 되돌리는 함수
  const onScreen = (el) => el.isConnected && el.clientHeight > 0;

  function holdBox(el) {
    if (!el || held.has(el) || !onScreen(el)) return;
    const { scrollTop, scrollLeft } = el;
    held.set(el, () => { el.scrollTop = scrollTop; el.scrollLeft = scrollLeft; });
  }

  function holdText(view) {
    const el = view.scrollDOM;
    if (held.has(el) || !onScreen(el)) return;
    const { doc } = view.state;
    const { scrollTop, scrollLeft } = el;
    const effects = view.scrollSnapshot();
    held.set(el, () => {
      // 가려진 사이에 새 답이 왔으면 앞의 자리는 뜻이 없다: 맨 위부터 보인다.
      if (view.state.doc !== doc) { if (view !== devtools.editor) el.scrollTop = 0; } else if (el.scrollTop !== scrollTop || el.scrollLeft !== scrollLeft) view.dispatch({ effects });
    });
  }
  const holdConsole = () => { holdText(devtools.editor); holdText(devtools.answer.view); };

  /** 앱이 창을 옮기기 직전에 부른다. 가려져 있는 칸은 자리를 알 수 없으므로(0으로 읽힌다) 가려질 때 적어 둔 것을 그대로 둔다. */
  function freeze() {
    holdBox($nav);
    holdBox($page.querySelector('.os-page-body'));
    holdConsole();
    if (detailViewer) holdText(detailViewer.view);
  }

  /** 다시 보이는 칸들을 적어 둔 자리로 되돌린다. 아직 가려진 칸은 보일 때까지 두고, 다시 그려 없어진 칸은 잊는다. */
  function resync() {
    for (const [el, restore] of held) {
      if (el.isConnected && !onScreen(el)) continue;
      held.delete(el);
      if (el.isConnected) restore();
    }
  }

  const offImported = onConnsImported((kind) => { if (kind === 'opensearch' && !disposed) loadKnown(); });
  // 편집기의 글꼴과 크기는 코드 보기·프로젝트 항목과 같은 설정을 쓴다.
  const unwatchFont = watchCodeFont(({ family, size }) => {
    root.style.setProperty('--rust-font', family);
    root.style.setProperty('--rust-size', `${size}px`);
    devtools.measure();
  });
  $consoleHost.hidden = shown !== 'console';
  drawBar();
  drawGate();

  return {
    ready: loadKnown(),
    focus: () => {
      if (!connected()) ($gate.querySelector('input, .s3-go, button') || $gate).focus();
      else if (shown === 'console') devtools.focus();
      else $page.focus();
    },
    title,
    state: () => ({ conn: conn?.id || '', name: conn ? labelOf(conn) : '', view: shown, ...devtools.state() }),
    tone: () => (connected() && devtools.running() ? 'busy' : ''),
    /** 닫으면 중지되는 일(없으면 빈 글). */
    work: () => (connected() && devtools.running() ? '요청 응답 대기 중' : ''),
    async close() { return true; },
    dispose() {
      disposed = true;
      offImported();
      unwatchFont();
      detailViewer?.destroy();
      devtools.destroy();
      if (handle != null) { const own = handle; handle = null; invoke('os_disconnect', { handle: own }).catch(() => {}); }
      root.remove();
    },
    connected,
    product: productText,
    url: () => session?.info.url || '',
    /** F5: 보고 있는 현황을 다시 읽는다. Dev Tools에서는 아무것도 보내지 않는다(보내기는 Ctrl+Enter와 버튼뿐이다). */
    refresh: () => { if (shown !== 'console') reload(); },
    freeze,
    resync,
    // 아래는 시험과 다른 모듈이 쓰는 창구다.
    connect, disconnect, reconnect, open, send, detail,
    devtools,
    conn: () => conn,
    session: () => session,
    problem: () => gateProblem,
    busy: () => busy,
    root,
  };
}
