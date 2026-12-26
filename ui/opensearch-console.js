// OpenSearch 항목의 Dev Tools: 왼쪽에 요청을 적고 Ctrl+Enter로 보내면 오른쪽에 답이 나온다(OpenSearch Dashboards의 Dev Tools와 같은 표기).
//
// - 글 나누기·본문 바꾸기·정리·완성 규칙은 opensearch-text.js에 있다. 여기는 편집기(CodeMirror)와 화면이다.
// - 보낼 때는 커서가 놓인 요청 하나, 고른 부분이 있으면 거기 걸친 요청들을 차례로 보낸다.
// - 답의 JSON은 앱이 들여쓰기로 정리해 준다(큰 숫자와 소수 자릿수를 바꾸지 않으려고 화면에서 JSON으로 읽지 않는다).
// - 위험한 요청(인덱스 삭제 등)은 앱이 먼저 까닭을 돌려주고, 사용자가 확인하면 보낸다.

import {
  EditorView, Compartment, Decoration, GutterMarker, Prec, StateField, StreamLanguage, autocompletion, closeCompletion, completionKeymap, completionStatus,
  foldService, gutter, indentUnit, keymap, snippet, startCompletion,
} from './vendor/codemirror/cm.js';
import { createState, isLarge, replaceText } from './rust-editor.js';
import { HEAD_LINE, completeBody, completePath, fieldsOf, formatBody, isNdjson, parseRequests, hideSecrets, requestAt, requestsIn, toBody, toCurl, tokenize, balanced } from './opensearch-text.js';

/** 저장해 두는 글의 한도(글자)와 이력의 수·본문 길이. 화면의 저장 공간(localStorage)은 앱 전체가 500만 자를 나눠 쓴다. */
export const MAX_SAVED = 100_000;
const MAX_HISTORY = 40;
const MAX_HISTORY_BODY = 4000;
const MAX_HISTORY_TOTAL = 40_000;
/** 인덱스 이름과 필드를 다시 읽는 간격(완성을 쓸 때만 읽는다). */
const NAMES_AGE = 60_000;
/** 완성이 매핑을 기다리는 시간. 넘으면 필드 없이 보이고, 다음부터 쓴다. */
const FIELD_WAIT = 1500;
/** 한글 조합을 막 끝낸 Enter·Tab·위아래 글쇠는 완성을 고르지 않는다. */
const GUARDED_KEYS = new Set(['Enter', 'Tab', 'ArrowUp', 'ArrowDown', 'PageUp', 'PageDown']);
const COMPOSITION_GUARD = 120;

export const SAMPLE = `# Ctrl+Enter: 커서가 있는 요청 보내기 · Ctrl+Space: 자동 완성
GET _cat/indices?v&s=index

GET _search
{
  "size": 10,
  "query": {
    "match_all": {}
  }
}
`;

/** 메뉴에서 넣는 예제. */
const EXAMPLES = [
  ['인덱스 목록', 'GET _cat/indices?v&s=store.size:desc'],
  ['최근 문서 검색', 'GET logs-*/_search\n{\n  "size": 20,\n  "sort": [\n    { "@timestamp": { "order": "desc" } }\n  ],\n  "query": {\n    "bool": {\n      "filter": [\n        { "range": { "@timestamp": { "gte": "now-1h" } } }\n      ]\n    }\n  }\n}'],
  ['필드 값별 개수', 'GET logs-*/_search\n{\n  "size": 0,\n  "aggs": {\n    "값별": {\n      "terms": { "field": "level.keyword", "size": 20 }\n    }\n  }\n}'],
  ['시간대별 개수', 'GET logs-*/_search\n{\n  "size": 0,\n  "aggs": {\n    "시간별": {\n      "date_histogram": {\n        "field": "@timestamp",\n        "fixed_interval": "1h",\n        "time_zone": "+09:00"\n      }\n    }\n  }\n}'],
  ['SQL 조회', 'POST _plugins/_sql\n{\n  "query": "SELECT * FROM logs LIMIT 20"\n}'],
  ['인덱스 만들기', 'PUT new-index\n{\n  "settings": {\n    "number_of_shards": 1,\n    "number_of_replicas": 1\n  },\n  "mappings": {\n    "properties": {\n      "name": { "type": "keyword" },\n      "created": { "type": "date" }\n    }\n  }\n}'],
  ['문서 일괄 추가(_bulk)', 'POST _bulk\n{"index": {"_index": "new-index", "_id": "1"}}\n{"name": "첫째", "created": "2026-01-01"}\n{"index": {"_index": "new-index", "_id": "2"}}\n{"name": "둘째", "created": "2026-01-02"}'],
  ['샤드가 할당되지 않은 이유', 'GET _cluster/allocation/explain'],
];

// 형식은 한 번만 만든다: 부를 때마다 만들면(toLocaleString) 줄이 수만 개인 표에서 몇 초가 걸린다.
const ONE_DIGIT = new Intl.NumberFormat('ko-KR', { maximumFractionDigits: 1 });
const NO_DIGIT = new Intl.NumberFormat('ko-KR', { maximumFractionDigits: 0 });

export const bytesText = (bytes) => {
  const n = Number(bytes);
  if (!Number.isFinite(n)) return '';
  const units = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'];
  let at = 0;
  let value = n;
  while (Math.abs(value) >= 1024 && at < units.length - 1) { value /= 1024; at += 1; }
  return `${(value < 10 && at ? ONE_DIGIT : NO_DIGIT).format(value)} ${units[at]}`;
};

/** HTTP로는 성공(200)이지만 일부가 실패한 답: 놓치기 쉬워 따로 알린다. 앞부분만 본다(답이 클 수 있다). */
export function partialFailures(path, text) {
  const head = text.slice(0, 1500);
  const out = [];
  if (/(^|\/)_bulk/.test(path) && /"errors":\s*true/.test(head)) out.push('일부 문서가 처리되지 않았습니다. 응답의 items에서 error가 있는 항목을 확인하세요.');
  if (/"timed_out":\s*true/.test(head)) out.push('시간이 초과되어 일부만 처리했습니다(timed_out).');
  const failed = /"_shards":\s*\{[^{}[\]]*"failed":\s*([1-9]\d*)/.exec(head);
  if (failed && !/(^|\/)_stats/.test(path)) out.push(`샤드 ${failed[1]}개가 응답하지 않아 결과가 일부 누락되었을 수 있습니다.`);
  return out;
}

// ───────────────────────── 읽기 전용 창(답·매핑 등) ─────────────────────────

/** 글을 보여 주는 읽기 전용 편집기(접기·찾기·문법 강조). */
export function createViewer(host, { wrap = false } = {}) {
  const wrapSlot = new Compartment();
  let wrapped = wrap;
  const stateOf = (text, json) => createState({
    text, path: json ? 'answer.json' : 'answer.txt', readOnly: true, large: isLarge(text),
    extra: [wrapSlot.of(wrapped ? EditorView.lineWrapping : [])],
  });
  const view = new EditorView({ state: stateOf('', false), parent: host });
  return {
    view,
    set(text, json) { view.setState(stateOf(text, json)); view.scrollDOM.scrollTop = 0; },
    text: () => view.state.doc.toString(),
    wrapped: () => wrapped,
    setWrap(on) { wrapped = on; view.dispatch({ effects: wrapSlot.reconfigure(on ? EditorView.lineWrapping : []) }); },
    destroy: () => view.destroy(),
  };
}

// ───────────────────────── 편집기 ─────────────────────────

/** 문법 강조: 요청의 첫 줄과 JSON 본문. */
const consoleLanguage = StreamLanguage.define({
  name: 'opensearch-console',
  startState: () => ({ triple: false, head: 0, depth: 0, block: false }),
  copyState: (state) => ({ ...state }),
  token(stream, state) {
    if (stream.sol()) {
      state.head = 0;
      if (!state.triple && !state.block && HEAD_LINE.test(stream.string)) { state.head = 1; state.depth = 0; }
    }
    if (state.triple) {
      if (stream.skipTo('"""')) { stream.match('"""'); state.triple = false; } else stream.skipToEnd();
      return 'string';
    }
    if (state.block) {
      if (stream.skipTo('*/')) { stream.match('*/'); state.block = false; } else stream.skipToEnd();
      return 'comment';
    }
    if (stream.eatSpace()) {
      if (state.head > 1 && /^(#|\/\/)/.test(stream.string.slice(stream.pos))) { stream.skipToEnd(); return 'comment'; }
      return null;
    }
    if (state.head === 1) { stream.eatWhile(/[a-z]/i); state.head = 2; return 'keyword'; }
    if (state.head === 2) { if (stream.eat('?')) { state.head = 3; return 'attributeName'; } stream.eatWhile(/[^\s?]/); return 'typeName'; }
    if (state.head === 3) { stream.eatWhile(/\S/); return 'attributeName'; }
    if (stream.match('"""')) { state.triple = true; return 'string'; }
    if (stream.peek() === '#' || stream.match('//', false)) { stream.skipToEnd(); return 'comment'; }
    if (stream.match('/*')) { state.block = true; return 'comment'; }
    if (stream.eat('"')) {
      let escaped = false;
      for (let c = stream.next(); c != null && (escaped || c !== '"'); c = stream.next()) escaped = !escaped && c === '\\';
      return /^\s*:/.test(stream.string.slice(stream.pos)) ? 'propertyName' : 'string';
    }
    if (stream.match(/^-?\d+(\.\d+)?([eE][+-]?\d+)?/)) return 'number';
    if (stream.match(/^(true|false|null)\b/)) return 'atom';
    const c = stream.next();
    if (c === '{' || c === '[') state.depth += 1;
    if (c === '}' || c === ']') state.depth = Math.max(0, state.depth - 1);
    return null;
  },
  indent(state, after, context) {
    if (state.triple || state.block) return null;
    return Math.max(0, state.depth - (/^\s*[}\]]/.test(after) ? 1 : 0)) * context.unit;
  },
  languageData: { commentTokens: { line: '#' }, closeBrackets: { brackets: ['{', '[', '"', '"""'] }, indentOnInput: /^\s*[}\]]$/ },
});

/** 줄 끝의 `{`·`[`부터 짝이 맞는 곳까지 접는다. */
const folding = foldService.of((state, lineStart, lineEnd) => {
  const line = state.doc.sliceString(lineStart, lineEnd);
  if (!/[{[]\s*$/.test(line) || HEAD_LINE.test(line)) return null;
  const from = lineStart + line.trimEnd().length;
  const text = state.doc.sliceString(from - 1, Math.min(state.doc.length, from + 60_000));
  let depth = 0;
  for (const token of tokenize(text, true)) {
    if (token.kind === 'open') depth += 1;
    if (token.kind === 'close' && --depth === 0) return from - 1 + token.from > lineEnd ? { from, to: from - 1 + token.from } : null;
  }
  return null;
});

/** 요청 줄의 왼쪽에 놓는 ▶. */
class RunMarker extends GutterMarker {
  toDOM() {
    const el = document.createElement('span');
    el.textContent = '▶';
    el.title = '이 요청 보내기';
    return el;
  }
}
const runMarker = new RunMarker();

/** 글이 바뀔 때만 다시 나눈다. */
const requestsField = StateField.define({
  create: (state) => parseRequests(state.doc.toString()),
  update: (value, tr) => (tr.docChanged ? parseRequests(tr.newDoc.toString()) : value),
});

/** 커서가 놓인 요청의 줄들에 옅은 표시. */
const currentField = StateField.define({
  create: (state) => markCurrent(state),
  update: (value, tr) => (tr.docChanged || tr.selection ? markCurrent(tr.state) : value),
  provide: (field) => EditorView.decorations.from(field),
});
const currentLine = Decoration.line({ class: 'os-current' });
function markCurrent(state) {
  const request = requestAt(state.field(requestsField), state.selection.main.head);
  if (!request) return Decoration.none;
  const marks = [];
  const last = state.doc.lineAt(Math.min(request.end, state.doc.length)).number;
  for (let n = state.doc.lineAt(request.start).number; n <= last && marks.length < 2000; n += 1) marks.push(currentLine.range(state.doc.line(n).from));
  return Decoration.set(marks);
}

/** 완성 틀의 `${값}`을 CodeMirror의 번호 붙은 자리(`${1:값}`)로 바꾼다(숫자 값이 번호로 읽히지 않게). */
const numbered = (template) => {
  let n = 0;
  return template.replace(/\$\{([^{}]*)\}/g, (_all, text) => `\${${(n += 1)}:${text}}`);
};

/** 열쇠 완성: `"이름": 값의 틀`을 넣는다. 이미 `:`이 뒤에 있으면 이름만 바꾼다. */
function applyKey(label, insert) {
  return (view, completion, from, to) => {
    const doc = view.state.doc;
    const start = from > 0 && doc.sliceString(from - 1, from) === '"' ? from - 1 : from;
    const end = start < from && doc.sliceString(to, to + 1) === '"' ? to + 1 : to;
    const after = doc.sliceString(end, Math.min(doc.length, end + 200));
    if (/^\s*:/.test(after)) {
      view.dispatch({ changes: { from: start, to: end, insert: JSON.stringify(label) }, selection: { anchor: start + JSON.stringify(label).length }, userEvent: 'input.complete' });
      return;
    }
    snippet(`${JSON.stringify(label)}: ${numbered(insert)}${/^\s*"/.test(after) ? ',' : ''}`)(view, completion, start, end);
  };
}

/** 값 완성: 따옴표로 감싸 넣는다(이미 따옴표 안이면 안쪽만). */
function applyValue(label) {
  return (view, _completion, from, to) => {
    const doc = view.state.doc;
    const quoted = from > 0 && doc.sliceString(from - 1, from) === '"';
    const closed = quoted && doc.sliceString(to, to + 1) === '"';
    const insert = quoted ? `${label}${closed ? '' : '"'}` : `"${label}"`;
    view.dispatch({ changes: { from, to, insert }, selection: { anchor: from + insert.length + (closed ? 1 : 0) }, userEvent: 'input.complete' });
  };
}

/**
 * Dev Tools를 만든다.
 *   given — { make, setStatus, showMenu, invoke, send(method, path, body, options), cancel(ticket), info(), connected() }
 *   saved — { text, share, wrap, history }
 */
export function createConsole(host, given, saved, onChange) {
  const { make, setStatus, showMenu, invoke } = given;
  const names = { indices: [], aliases: [], at: 0, loading: null };
  const fields = new Map(); // 인덱스 식 → { at, list, loading }
  let history = Array.isArray(saved.history) ? saved.history.filter((entry) => entry && typeof entry.path === 'string' && typeof entry.method === 'string').slice(0, MAX_HISTORY) : [];
  let running = null;             // 보내는 중이면 { ticket, stopped }
  let gone = false;               // 항목을 닫았다
  let lastCompositionEnd = -1e9;
  let changeTimer = 0;

  const button = (label, tip, action, cls = '') => {
    const b = make('button', cls, label);
    b.title = tip;
    b.onclick = action;
    return b;
  };

  // ── 뼈대 ──
  const $send = button('▶ 보내기', '커서가 있는 요청(선택 영역이 있으면 그 안의 요청) 보내기 (Ctrl+Enter)', () => run(), 'os-send');
  const $stop = button('■ 중지', '보낸 요청을 중지', () => stop());
  const $format = button('서식 지정', '커서가 있는 요청의 본문 정리 (Alt+Shift+F)', () => format());
  const $curl = button('cURL 복사', 'bash용 curl 명령으로 복사(비밀번호 제외)', () => copyCurl());
  const $examples = button('예제 ▾', '자주 쓰는 요청 넣기', (ev) => showMenu(ev, EXAMPLES.map(([label, text]) => ({ label, action: () => put(text) }))));
  const $history = button('기록 ▾', '보낸 요청 다시 넣기', (ev) => historyMenu(ev));
  const $big = make('span', 'os-big', '길어서 저장 안 됨');
  $big.title = `${MAX_SAVED.toLocaleString('ko-KR')}자를 넘는 텍스트는 저장되지 않아 앱을 닫으면 사라집니다`;
  const tools = make('div', 'os-tools');
  tools.append($send, $stop, $format, $curl, $examples, $history, $big);

  const $state = make('span', 'os-answer-state', '');
  const $meta = make('span', 'os-answer-meta', '');
  const $wrap = button('줄 바꿈', '긴 줄을 창 너비에 맞춤', () => { answer.setWrap(!answer.wrapped()); drawAnswerBar(); onChange(); });
  const $copy = button('복사', '응답 전체 복사', () => invoke('clipboard_write', { text: answer.text() }).then(() => setStatus('응답을 복사했습니다.')).catch((err) => setStatus(String(err))));
  const answerBar = make('div', 'os-tools');
  answerBar.append($state, $meta, make('span', 'db-gap'), $wrap, $copy);
  const $warn = make('div', 'os-warnings');
  $warn.hidden = true;

  const $edit = make('div', 'os-edit');
  const $editor = make('div', 'os-cm');
  $edit.append(tools, $editor);
  const $grip = make('div', 'db-grip db-grip-x');
  const $answer = make('div', 'os-answer');
  const $answerText = make('div', 'os-cm');
  $answer.append(answerBar, $warn, $answerText);
  const root = make('div', 'os-console');
  root.append($edit, $grip, $answer);
  host.append(root);
  const answer = createViewer($answerText, { wrap: saved.wrap !== false });

  let share = Math.min(Math.max(Number(saved.share) || 0.5, 0.2), 0.8);
  const applyShare = () => { $edit.style.flex = `0 0 ${Math.round(share * 1000) / 10}%`; };
  applyShare();
  $grip.addEventListener('pointerdown', (ev) => {
    ev.preventDefault();
    $grip.setPointerCapture(ev.pointerId);
    const move = (e) => {
      const box = root.getBoundingClientRect();
      // 좁은 창에서는 위아래로 놓인다(items.css).
      const stacked = getComputedStyle(root).flexDirection === 'column';
      share = Math.min(Math.max(stacked ? (e.clientY - box.top) / Math.max(1, box.height) : (e.clientX - box.left) / Math.max(1, box.width), 0.2), 0.8);
      applyShare();
    };
    const up = () => { for (const type of ['pointerup', 'pointercancel']) $grip.removeEventListener(type, up); $grip.removeEventListener('pointermove', move); onChange(); };
    $grip.addEventListener('pointermove', move);
    for (const type of ['pointerup', 'pointercancel']) $grip.addEventListener(type, up);
  });

  // ── 자동 완성 ──

  /** 인덱스·별칭 이름을 읽어 둔다(완성을 쓸 때만, 1분에 한 번까지). 권한이 없으면 이름 없이 쓴다. */
  function loadNames() {
    if (names.loading || !given.connected() || Date.now() - names.at < NAMES_AGE) return names.loading || Promise.resolve();
    // 답이 JSON 목록이 아니어도(중간 게이트웨이의 안내 등) 이름 없이 쓴다.
    const read = (path, key) => given.send('GET', path, '').then((reply) => (reply.status === 200 ? JSON.parse(reply.text).map((row) => row[key]).filter(Boolean) : [])).catch(() => []);
    const own = names.loading = Promise.all([read('_cat/indices?format=json&h=index&expand_wildcards=all', 'index'), read('_cat/aliases?format=json&h=alias', 'alias')]).then(([indices, aliases]) => {
      // 읽는 사이에 접속을 끊었거나 다른 서버에 접속했다(forget): 앞 서버의 이름을 쓰지 않는다.
      if (names.loading !== own) return;
      Object.assign(names, { indices: [...new Set(indices)].sort(), aliases: [...new Set(aliases)].filter((name) => !name.startsWith('.')).sort(), at: Date.now(), loading: null });
    });
    return own;
  }

  /** 요청이 보는 인덱스의 필드. 인덱스를 적지 않은 요청이면 읽지 않는다(모든 매핑은 너무 클 수 있다). */
  async function fieldsFor(path) {
    const index = path.replace(/^\//, '').split(/[/?]/)[0];
    if (!index || index.startsWith('_') || !given.connected()) return [];
    let entry = fields.get(index);
    if (!entry || (!entry.loading && Date.now() - entry.at > NAMES_AGE)) {
      entry = { at: Date.now(), list: entry?.list || [], loading: null };
      fields.set(index, entry);
      entry.loading = given.send('GET', `${index}/_mapping`, '').then((reply) => { if (reply.status === 200) entry.list = fieldsOf(JSON.parse(reply.text)); }).catch(() => {}).finally(() => { entry.loading = null; });
    }
    if (entry.loading && !entry.list.length) await Promise.race([entry.loading, new Promise((done) => setTimeout(done, FIELD_WAIT))]);
    return entry.list;
  }

  async function source(context) {
    const { state, pos } = context;
    if (context.view?.composing) return null;
    const line = state.doc.lineAt(pos);
    const typed = state.doc.sliceString(line.from, pos);
    const requests = state.field(requestsField);
    const request = requests.filter((one) => one.start <= pos).pop();
    const head = /^(\s*(?:GET|POST|PUT|DELETE|HEAD|PATCH)\s+)(\S*)$/i.exec(typed);
    if (head && (!request || request.start === line.from || pos > request.end || request.headEnd >= pos)) {
      await Promise.race([loadNames(), new Promise((done) => setTimeout(done, FIELD_WAIT))]);
      const found = context.aborted ? null : completePath(head[2], names);
      if (!found) return null;
      return { from: line.from + head[1].length + found.from, options: found.items.map((item) => ({ label: item.label, type: item.kind, detail: item.detail, boost: item.detail ? 1 : 0 })), validFor: /^[^\s?&=,/]*$/ };
    }
    // 요청 사이의 줄: 방식을 권한다.
    if (/^\s*[a-z]*$/i.test(typed) && (!request || (pos > request.end && balanced(tokenize(request.body))))) {
      if (!typed.trim() && !context.explicit) return null;
      return { from: line.from + typed.length - typed.trimStart().length, options: ['GET', 'POST', 'PUT', 'DELETE', 'HEAD'].map((label, at) => ({ label, type: 'keyword', boost: 5 - at, apply: `${label} ` })), validFor: /^[a-z]*$/i };
    }
    if (!request || pos <= request.headEnd) return null;
    const before = state.doc.sliceString(request.bodyStart, pos);
    const first = completeBody(request.method, request.path, before, { names });
    // 따옴표를 막 연 자리나 글자를 적는 자리에서만 스스로 뜬다.
    if (!context.explicit && !/["\w.@가-힣]$/.test(typed)) return null;
    const list = await fieldsFor(request.path);
    if (context.aborted) return null;
    const found = completeBody(request.method, request.path, before, { fields: list, names }) || first;
    if (!found) return null;
    return {
      from: request.bodyStart + found.from,
      options: found.items.map((item) => ({ label: item.label, type: item.kind, detail: item.detail, boost: item.kind === 'variable' ? 1 : 0, apply: item.key ? applyKey(item.label, item.insert) : item.bare ? item.label : applyValue(item.label) })),
      validFor: /^[\w.\-@가-힣]*$/,
    };
  }

  // ── 편집기 ──

  const start = typeof saved.text === 'string' ? saved.text : SAMPLE;
  const guard = (fn) => (view) => { if (view.composing) return false; fn(); return true; };
  const editor = new EditorView({
    parent: $editor,
    state: createState({
      text: start, path: 'console', large: false,
      keys: [
        { key: 'Mod-Enter', run: guard(() => run()), preventDefault: true },
        { key: 'Shift-Alt-f', run: guard(() => format()), preventDefault: true },
        ...completionKeymap,
      ],
      onUpdate: (update) => {
        if (!update.docChanged) return;
        clearTimeout(changeTimer);
        changeTimer = setTimeout(() => { drawTools(); onChange(); }, 600);
      },
      extra: [
        consoleLanguage, folding, requestsField, currentField, Prec.highest(indentUnit.of('  ')),
        gutter({
          class: 'os-run-gutter',
          lineMarker: (view, line) => (view.state.field(requestsField).some((request) => request.start === line.from) ? runMarker : null),
          lineMarkerChange: (update) => update.docChanged,
          domEventHandlers: {
            mousedown(view, line, ev) {
              const request = view.state.field(requestsField).find((one) => one.start === line.from);
              if (!request || ev.button !== 0) return false;
              view.dispatch({ selection: { anchor: request.start } });
              view.focus();
              run([request]);
              return true;
            },
          },
        }),
        autocompletion({ override: [source], activateOnTyping: true, activateOnTypingDelay: 100, maxRenderedOptions: 100, icons: false, tooltipClass: () => 'os-complete' }),
        Prec.highest(EditorView.domEventHandlers({
          compositionend() { lastCompositionEnd = performance.now(); return false; },
          keydown(ev, view) {
            if (ev.isComposing || ev.keyCode === 229) return false;
            // 누르고 있어서 되풀이되는 Ctrl+Enter로 같은 요청(문서 넣기 등)을 거듭 보내지 않는다.
            if (ev.repeat && ev.key === 'Enter' && ev.ctrlKey) { ev.preventDefault(); return true; }
            if (GUARDED_KEYS.has(ev.key) && performance.now() - lastCompositionEnd < COMPOSITION_GUARD && completionStatus(view.state)) closeCompletion(view);
            return false;
          },
        })),
      ],
    }),
  });

  const allRequests = () => editor.state.field(requestsField);
  /** 보낼 요청들: 고른 부분에 걸친 것들, 없으면 커서가 놓인 것. */
  function picked() {
    const { from, to } = editor.state.selection.main;
    if (from !== to) return requestsIn(allRequests(), from, to);
    const one = requestAt(allRequests(), from);
    return one ? [one] : [];
  }

  // ── 보내기 ──

  function remember(request, body) {
    // 계정·비밀번호가 들어갈 수 있는 보안 설정 요청은 이력에 남기지 않는다.
    if (/_security/i.test(request.path)) return;
    const entry = { method: request.method, path: request.path, body: body.length <= MAX_HISTORY_BODY ? hideSecrets(body) : '', cut: body.length > MAX_HISTORY_BODY };
    let left = MAX_HISTORY_TOTAL;
    history = [entry, ...history.filter((old) => old.method !== entry.method || old.path !== entry.path || old.body !== entry.body)]
      .slice(0, MAX_HISTORY).filter((one) => (left -= one.path.length + one.body.length) > 0);
  }

  const headOf = (request) => `${request.method} ${request.path}`;
  const clip = (text, size) => (text.length > size ? `${text.slice(0, size)}…` : text);

  async function run(list = picked()) {
    if (running || !given.connected()) return;
    if (!list.length) { setStatus('보낼 요청이 없습니다. 예: GET _cat/indices?v'); return; }
    const own = { stopped: false, ticket: 0 };
    running = own;
    $state.textContent = '보내는 중…';
    $state.className = 'os-answer-state';
    $meta.textContent = clip(headOf(list[0]), 80);
    drawTools();
    const many = list.length > 1;
    const parts = [];
    let last = null;
    let problem = '';
    let refused = false;
    const warnings = new Set();
    for (const [at, request] of list.entries()) {
      const ndjson = isNdjson(request.path);
      if (request.body.trim() && !balanced(tokenize(request.body))) { problem = `본문의 괄호나 따옴표가 맞지 않습니다: ${headOf(request)}`; break; }
      if (many) $meta.textContent = `${at + 1}/${list.length} · ${clip(headOf(request), 70)}`;
      try {
        const reply = await given.send(request.method, request.path, toBody(request.body, ndjson), { pretty: true, ask: true, onTicket: (ticket) => { own.ticket = ticket; } });
        if (gone) return; // 기다리는 사이에 항목을 닫았다.
        if (!reply) { problem = `보내지 않았습니다: ${headOf(request)}`; refused = true; break; }
        last = reply;
        remember(request, request.body.trim());
        for (const text of reply.warnings) warnings.add(`서버 경고: ${text}`);
        if (reply.status < 400) for (const text of partialFailures(request.path, reply.text)) warnings.add(many ? `${headOf(request)}: ${text}` : text);
        parts.push({ request, reply });
        // 바꾸는 요청 뒤에는 이름과 필드를 다시 읽게 한다.
        if (request.method !== 'GET' && request.method !== 'HEAD') { names.at = 0; fields.clear(); }
      } catch (err) {
        if (gone) return;
        problem = String(err);
        break;
      }
      if (own.stopped) break;
    }
    running = null;
    if (root.isConnected || !many) show(parts, problem, many, [...warnings], last, refused);
    drawTools();
    onChange();
  }

  /** 답을 보여 준다. 여러 요청이면 `# 요청 → 상태` 줄을 앞에 붙여 이어 보인다. */
  function show(parts, problem, many, warnings, last, refused = false) {
    const comment = (text) => text.split('\n').map((line) => `# ${line}`).join('\n');
    const bodyOf = ({ reply }) => reply.text || (reply.status < 400 ? '' : comment(reply.reason || `HTTP ${reply.status}`));
    let text = many ? parts.map((part) => `# ${headOf(part.request)} → ${part.reply.status} ${part.reply.reason} (${part.reply.ms.toLocaleString('ko-KR')}ms)\n${bodyOf(part)}`).join('\n\n') : parts.map(bodyOf).join('');
    if (problem) text = `${text}${text ? '\n\n' : ''}${parts.length || many ? comment(problem) : problem}`;
    const json = !many && !problem && !!last?.json;
    answer.set(text, json || many);
    const bad = !!problem || parts.some((part) => part.reply.status >= 400);
    $state.className = `os-answer-state ${refused ? '' : bad ? 'bad' : 'ok'}`;
    if (refused) $state.textContent = '보내지 않음';
    else if (problem) $state.textContent = problem.startsWith('중지했습니다') ? '■ 중지' : '✖ 실패';
    else if (many) $state.textContent = `${bad ? '✖' : '✔'} 요청 ${parts.length.toLocaleString('ko-KR')}개`;
    else $state.textContent = `${bad ? '✖' : '✔'} ${last.status} ${last.reason}`.trim();
    const took = parts.reduce((sum, part) => sum + part.reply.ms, 0);
    const size = parts.reduce((sum, part) => sum + part.reply.size, 0);
    $meta.textContent = parts.length ? [`${took.toLocaleString('ko-KR')}ms`, bytesText(size), last?.cut ? '너무 커서 앞의 16MB만 표시' : ''].filter(Boolean).join(' · ') : '';
    $meta.title = '';
    const why = !problem && !many ? last?.error : '';
    const notes = [why ? `✖ ${why}` : '', ...warnings.map((warning) => `▲ ${warning}`)].filter(Boolean);
    $warn.hidden = !notes.length;
    $warn.replaceChildren(...notes.map((note) => make('div', '', note)));
    setStatus(problem ? problem.split('\n')[0] : many ? `요청 ${parts.length}개를 보냈습니다.` : `${headOf(parts[0].request)} → ${last.status} (${last.ms.toLocaleString('ko-KR')}ms)`);
  }

  function stop() {
    if (!running) return;
    running.stopped = true;
    $state.textContent = '중지하는 중…';
    given.cancel(running.ticket);
  }

  function drawTools() {
    const on = given.connected();
    $send.disabled = !on || !!running;
    $stop.disabled = !running;
    $curl.disabled = !on;
    $big.hidden = editor.state.doc.length <= MAX_SAVED;
  }
  function drawAnswerBar() {
    $wrap.classList.toggle('on', answer.wrapped());
  }

  // ── 편집 ──

  /** 커서가 놓인 요청(들)의 본문을 정리한다. */
  function format() {
    const changes = [];
    let broken = 0;
    for (const request of picked()) {
      if (!request.body.trim()) continue;
      const text = formatBody(request.body, isNdjson(request.path));
      if (text === null) broken += 1;
      else if (text !== request.body) changes.push({ from: request.bodyStart, to: request.end, insert: text });
    }
    if (changes.length) editor.dispatch({ changes, userEvent: 'input.format', scrollIntoView: true });
    setStatus(broken ? '본문의 괄호·따옴표·쉼표가 맞지 않아 정리하지 않았습니다.' : changes.length ? '본문을 정리했습니다.' : '정리할 내용이 없습니다.');
  }

  /** 요청을 글 끝에 넣고 커서를 옮긴다(보내지는 않는다). */
  function put(text) {
    const doc = editor.state.doc;
    const old = doc.toString().trimEnd();
    const lead = old ? '\n\n' : '';
    const from = old.length + lead.length;
    editor.dispatch({ changes: { from: old.length, to: doc.length, insert: `${lead}${text}\n` }, selection: { anchor: from }, effects: EditorView.scrollIntoView(from, { y: 'center' }), userEvent: 'input.paste' });
    editor.focus();
  }

  async function copyCurl() {
    const request = picked()[0];
    if (!request) { setStatus('복사할 요청이 없습니다.'); return; }
    try {
      const ndjson = isNdjson(request.path);
      const url = await given.url(request.path);
      const { user, insecure } = given.info();
      await invoke('clipboard_write', { text: toCurl({ method: request.method, url, body: toBody(request.body, ndjson), ndjson, user, insecure }) });
      setStatus('cURL 명령을 복사했습니다(비밀번호는 실행할 때 curl이 묻습니다).');
    } catch (err) {
      setStatus(String(err));
    }
  }

  function historyMenu(ev) {
    if (!history.length) { showMenu(ev, [{ caption: '보낸 요청이 없습니다.' }]); return; }
    showMenu(ev, [
      ...history.slice(0, 25).map((entry) => ({ label: clip(`${entry.method} ${entry.path}${entry.body ? `  ${entry.body.replace(/\s+/g, ' ')}` : ''}`, 90), action: () => put(`${entry.method} ${entry.path}${entry.body ? `\n${entry.body}` : entry.cut ? '\n# 본문이 길어 기록에 남기지 않았습니다.' : ''}`) })),
      { label: '기록 지우기', action: () => { history = []; onChange(); } },
    ]);
  }

  drawTools();
  drawAnswerBar();

  return {
    root,
    editor,
    answer,
    run, stop, format, put, source,
    running: () => !!running,
    focus: () => editor.focus(),
    refresh: drawTools,
    measure() { editor.requestMeasure(); answer.view.requestMeasure(); },
    text: () => editor.state.doc.toString(),
    setText: (text) => replaceText(editor, text, { history: true }),
    select: (from, to = from) => editor.dispatch({ selection: { anchor: from, head: to } }),
    complete: () => startCompletion(editor),
    /** 다른 서버에 접속했거나 끊었다: 읽어 둔 이름과 필드를 버린다. */
    forget() { Object.assign(names, { indices: [], aliases: [], at: 0, loading: null }); fields.clear(); },
    state() {
      const text = editor.state.doc.length <= MAX_SAVED ? editor.state.doc.toString() : '';
      return { text: text === SAMPLE ? undefined : hideSecrets(text), share: Math.round(share * 1000) / 1000, wrap: answer.wrapped(), history };
    },
    destroy() { gone = true; clearTimeout(changeTimer); editor.destroy(); answer.destroy(); root.remove(); },
  };
}
