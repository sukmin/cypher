// OpenSearch 항목의 Dev Tools가 쓰는 글 다루기: 적은 글을 요청으로 나누고, 본문을 서버에 보낼 JSON으로 바꾸고, 정리하고,
// 커서 자리에서 무엇을 적을 수 있는지(자동 완성)를 정한다. 화면(DOM)과 앱 명령은 쓰지 않는다.
//
// 적는 법은 OpenSearch Dashboards의 Dev Tools와 같다:
//   GET logs-*/_search
//   {
//     "query": { "match_all": {} }   # 주석은 #, //, /* */
//   }
// 요청은 다음 `GET …` 줄 앞까지다. 본문에는 """여러 줄 글"""을 쓸 수 있고, _bulk·_msearch는 JSON을 이어 적는다.

export const METHODS = ['GET', 'POST', 'PUT', 'DELETE', 'HEAD', 'PATCH'];
/** 요청의 첫 줄: 방식과 경로(뒤의 빈칸까지. 빈칸을 여기서 떼면 빈칸이 긴 줄에서 제곱 시간이 걸린다). */
export const HEAD_LINE = /^\s*(GET|POST|PUT|DELETE|HEAD|PATCH)\s+(\S[^\n]*)$/i;

/** 경로 뒤에 붙인 주석(` # …`, ` // …`)과 빈칸을 뗀다. */
function cutComment(path) {
  const at = path.search(/\s(#|\/\/)/);
  return (at < 0 ? path : path.slice(0, at)).trimEnd();
}

/**
 * 줄 하나를 훑는다: { mode, solid }. `mode`는 줄 끝에서 """글"""이나 블록 주석 안인지('triple'·'block'·''),
 * `solid`는 주석이 아닌 글이 있었는지다. 낱말로 나누는 규칙(tokenize)과 같다.
 */
function scanLine(line, mode) {
  let solid = false;
  let i = 0;
  while (i < line.length) {
    if (mode) {
      const close = mode === 'triple' ? '"""' : '*/';
      const end = line.indexOf(close, i);
      if (mode === 'triple') solid = true;
      if (end < 0) return { mode, solid };
      i = end + close.length;
      mode = '';
    } else if (/\s/.test(line[i])) i += 1;
    else if (line[i] === '#' || line.startsWith('//', i)) break;
    else if (line.startsWith('/*', i)) { mode = 'block'; i += 2; } else {
      solid = true;
      if (line.startsWith('"""', i)) { mode = 'triple'; i += 3; } else if (line[i] === '"') {
        i += 1;
        while (i < line.length && line[i] !== '"') i += line[i] === '\\' ? 2 : 1;
        i += 1;
      } else i += 1;
    }
  }
  return { mode, solid: solid || mode === 'triple' };
}

/** `_bulk`·`_msearch`처럼 본문이 한 줄에 JSON 하나씩인 요청인지(앱의 `is_ndjson`과 같은 규칙). */
export function isNdjson(path) {
  const parts = String(path).split('?')[0].split('/').filter(Boolean);
  if (parts.length && (!parts[0].startsWith('_') || parts[0] === '_all')) parts.shift();
  return /^(_bulk|_bulk\/stream|_msearch|_msearch\/template)$/.test(parts.join('/'));
}

/**
 * 적은 글을 요청으로 나눈다: [{ method, path, start, headEnd, end, bodyStart, body }].
 * `end`는 요청의 마지막 글자(뒤따르는 빈 줄과 주석은 빼고), `body`는 적은 그대로의 본문이다.
 */
export function parseRequests(text) {
  const out = [];
  let current = null;
  let mode = '';
  let at = 0;
  for (const line of text.split('\n')) {
    const end = at + line.length;
    const head = mode ? null : HEAD_LINE.exec(line);
    if (head) {
      current = { method: head[1].toUpperCase(), path: cutComment(head[2]), start: at, headEnd: end, end, bodyStart: Math.min(end + 1, text.length), body: '' };
      out.push(current);
    } else {
      const seen = scanLine(line, mode);
      mode = seen.mode;
      if (current && seen.solid) current.end = end;
    }
    at = end + 1;
  }
  for (const request of out) request.body = request.end > request.headEnd ? text.slice(request.bodyStart, request.end) : '';
  return out;
}

/** 커서가 놓인 요청. 요청 사이의 빈 줄이면 앞의 요청이다. */
export function requestAt(requests, pos) {
  let found = null;
  for (const request of requests) if (request.start <= pos) found = request;
  return found || requests[0] || null;
}

/** 고른 부분에 걸친 요청들. */
export const requestsIn = (requests, from, to) => requests.filter((request) => request.start < to && request.end > from);

// ───────────────────────── 낱말로 나누기 ─────────────────────────

/**
 * 본문을 낱말로 나눈다: { kind: 'open'|'close'|'comma'|'colon'|'string'|'triple'|'comment'|'word', text, from, to, newline }.
 * `newline`은 앞에 줄바꿈이 있었는지다. 닫지 않은 문자열은 끝까지를 한 낱말로 보고 `open: true`를 단다.
 * `once`면 처음 연 괄호가 닫히는 곳까지만 나눈다(접을 곳을 찾을 때 뒤의 글을 모두 훑지 않게).
 */
export function tokenize(text, once = false) {
  const out = [];
  let i = 0;
  let depth = 0;
  let newline = true;
  const push = (kind, to, extra) => {
    out.push({ kind, text: text.slice(i, to), from: i, to, newline, ...extra });
    newline = false;
    i = to;
  };
  while (i < text.length) {
    const c = text[i];
    if (c === '\n') { newline = true; i += 1; } else if (/\s/.test(c)) i += 1;
    else if (c === '{' || c === '[') {
      push('open', i + 1);
      depth += 1;
    } else if (c === '}' || c === ']') {
      push('close', i + 1);
      depth -= 1;
      if (once && depth <= 0) break;
    } else if (c === ',') push('comma', i + 1);
    else if (c === ':') push('colon', i + 1);
    else if (c === '#' || text.startsWith('//', i)) {
      const end = text.indexOf('\n', i);
      push('comment', end < 0 ? text.length : end);
    } else if (text.startsWith('/*', i)) {
      const end = text.indexOf('*/', i + 2);
      push('comment', end < 0 ? text.length : end + 2, { block: true });
    } else if (text.startsWith('"""', i)) {
      const end = text.indexOf('"""', i + 3);
      push('triple', end < 0 ? text.length : end + 3, end < 0 ? { open: true } : {});
    } else if (c === '"') {
      let j = i + 1;
      while (j < text.length && text[j] !== '"' && text[j] !== '\n') j += text[j] === '\\' ? 2 : 1;
      const closed = text[j] === '"';
      push('string', Math.min(closed ? j + 1 : j, text.length), closed ? {} : { open: true });
    } else {
      let j = i + 1;
      while (j < text.length && !/[\s{}[\],:"#]/.test(text[j]) && !text.startsWith('//', j) && !text.startsWith('/*', j)) j += 1;
      push('word', j);
    }
  }
  return out;
}

const isValue = (token) => token?.kind === 'word' || token?.kind === 'string' || token?.kind === 'triple';

/** 값 뒤에 쉼표 없이 다음 값이 이어지는 곳이 있는지(`1 000`, `"size": 10 "from": 5`). 붙여 적으면 다른 값이 된다. */
function missingComma(tokens, ndjson = false) {
  let depth = 0;
  let last = null;
  for (const token of tokens) {
    if (token.kind === 'comment') continue;
    if (last && (isValue(last) || last.kind === 'close') && (isValue(token) || token.kind === 'open') && !(ndjson && !depth)) return true;
    if (token.kind === 'open') depth += 1;
    if (token.kind === 'close') depth -= 1;
    last = token;
  }
  return false;
}

/** """글""" → JSON 문자열. */
const tripleToJson = (token) => JSON.stringify(token.text.slice(3, token.open ? undefined : -3));

/**
 * 적은 본문을 서버에 보낼 글로 바꾼다: 주석을 걷고 """…"""를 JSON 문자열로 바꾼다. 숫자와 나머지 글은 그대로 둔다.
 * 한 줄에 JSON 하나씩인 요청(`ndjson`)이면 여러 줄에 걸쳐 적은 JSON을 한 줄로 잇는다.
 */
export function toBody(raw, ndjson = false) {
  if (!raw.trim()) return '';
  const tokens = tokenize(raw);
  if (!ndjson) {
    let out = '';
    let at = 0;
    for (const token of tokens) {
      if (token.kind !== 'comment' && token.kind !== 'triple') continue;
      out += raw.slice(at, token.from) + (token.kind === 'triple' ? tripleToJson(token) : '');
      at = token.to;
      // 주석을 사이에 둔 두 글이 한 낱말로 붙지 않게 띄운다(`1/* … */0`).
      if (token.block && /\S$/.test(out.slice(-1)) && /\S/.test(raw[at] || '')) out += ' ';
    }
    return (out + raw.slice(at)).trim();
  }
  const lines = [];
  let line = '';
  let depth = 0;
  let last = null;
  for (const token of tokens) {
    if (token.kind === 'comment') continue;
    if (token.kind === 'open') depth += 1;
    if (token.kind === 'close') depth -= 1;
    // 쉼표를 빠뜨린 값은 띄어 둔다: 붙이면(`1 000` → `1000`) 서버가 거절할 글이 다른 값으로 들어간다.
    if (line && isValue(last) && isValue(token)) line += ' ';
    last = token;
    line += token.kind === 'triple' ? tripleToJson(token) : token.text;
    if (depth <= 0) { lines.push(line); line = ''; depth = 0; }
  }
  if (line) lines.push(line);
  return lines.length ? `${lines.join('\n')}\n` : '';
}

// ───────────────────────── 정리 ─────────────────────────

const PAIRS = { '{': '}', '[': ']' };

/** 괄호와 따옴표가 모두 닫혔는지. */
export function balanced(tokens) {
  const stack = [];
  for (const token of tokens) {
    if (token.open) return false;
    if (token.kind === 'open') stack.push(PAIRS[token.text]);
    if (token.kind === 'close' && stack.pop() !== token.text) return false;
  }
  return !stack.length;
}

/** 짧은 배열(값만 든 것)을 한 줄에 적을 때의 길이. */
const LINE = 90;

/**
 * 본문을 두 칸 들여쓰기로 정리한다. 값·순서·주석은 그대로 두고 빈칸과 줄바꿈만 바꾼다. 괄호·따옴표가 맞지 않거나 쉼표가 빠졌으면 null.
 * 한 줄에 JSON 하나씩인 요청이면 JSON마다 한 줄로 적는다(JSON 안에 주석이 있으면 건드리지 않는다: null).
 */
export function formatBody(raw, ndjson = false) {
  const tokens = tokenize(raw);
  if (!tokens.length) return '';
  if (!balanced(tokens) || missingComma(tokens, ndjson)) return null;
  return ndjson ? formatLines(tokens) : formatTokens(tokens);
}

function formatLines(tokens) {
  const lines = [];
  let line = '';
  let depth = 0;
  for (const token of tokens) {
    if (token.kind === 'comment') {
      if (depth) return null;
      lines.push(token.text);
      continue;
    }
    if (token.kind === 'open') depth += 1;
    if (token.kind === 'close') depth -= 1;
    if (token.kind === 'triple' && token.text.includes('\n')) return null;
    line += token.kind === 'comma' ? ', ' : token.kind === 'colon' ? ': ' : token.text;
    if (!depth) { lines.push(line); line = ''; }
  }
  return lines.join('\n');
}

function formatTokens(tokens) {
  const lines = [];
  let line = '';
  let depth = 0;
  const feed = () => {
    if (line.trim()) lines.push(line.trimEnd());
    line = '  '.repeat(depth);
  };
  for (let i = 0; i < tokens.length; i += 1) {
    const token = tokens[i];
    const next = tokens[i + 1];
    if (token.kind === 'open') {
      if (next?.kind === 'close') { line += token.text + next.text; i += 1; continue; }
      const short = token.text === '[' ? shortArray(tokens, i) : null;
      if (short) { line += short.text; i = short.end; continue; }
      line += token.text;
      depth += 1;
      feed();
    } else if (token.kind === 'close') {
      depth -= 1;
      feed();
      line += token.text;
    } else if (token.kind === 'comma') {
      line += ',';
      // 같은 줄에 붙여 둔 주석은 그 줄에 남긴다.
      if (next?.kind === 'comment' && !next.newline) { line += ` ${next.text}`; i += 1; }
      feed();
    } else if (token.kind === 'colon') line += ': ';
    else if (token.kind === 'comment') {
      if (token.newline || !line.trim()) feed(); else line = `${line.trimEnd()} `;
      line += token.text;
      feed();
    } else line += token.text;
  }
  feed();
  return lines.join('\n');
}

/** `[`(자리 `at`)에서 시작하는 배열이 짧고 값만 들었으면 한 줄로 적은 글과 닫는 괄호의 자리. */
function shortArray(tokens, at) {
  const values = [];
  let width = 2;
  for (let i = at + 1; i < tokens.length; i += 1) {
    const token = tokens[i];
    const comma = tokens[i - 1].kind === 'comma';
    // 쉼표가 겹치거나 끝에 남은 배열은 적은 그대로 둔다(값만 옮기면 잘못 적은 것이 가려진다).
    if (token.kind === 'close') return comma ? null : { text: `[${values.join(', ')}]`, end: i };
    if (token.kind === 'comma') { if (comma || !values.length) return null; continue; }
    if ((token.kind !== 'string' && token.kind !== 'word') || (width += token.text.length + 2) > LINE) return null;
    values.push(token.text);
  }
  return null;
}

// ───────────────────────── 비밀번호 가리기 ─────────────────────────

const SECRET = /("(?:[\w-]+\.){0,8}(?:password|passwd|new_password|current_password|client_secret|secret_key|access_key|session_token|api_key|authorization)"\s*:\s*)(?:"""(?:(?:(?!"""|\n\s*(?:GET|POST|PUT|DELETE|HEAD|PATCH)\s)[^])*"""|[^\n]*)|"(?:[^"\\\n]|\\.)*")/gi;

/**
 * 저장해 둘 글에서 비밀번호·키 자리의 값을 비운다: `"password": "…"`나 `"password": """…"""` → `"password": ""`.
 * 아직 닫지 않은 `"""`는 그 줄의 끝까지만 비운다(뒤에 적어 둔 다른 요청까지 지우지 않게).
 */
export const hideSecrets = (text) => text.replace(SECRET, '$1""');

// ───────────────────────── cURL ─────────────────────────

const shellQuote = (text) => `'${text.replace(/'/g, "'\\''")}'`;

/** bash에 붙여 쓸 수 있는 curl 명령. 비밀번호는 넣지 않는다(curl이 묻는다). */
export function toCurl({ method, url, body, ndjson, user, insecure }) {
  const parts = ['curl', method === 'HEAD' ? '-I' : `-X ${method}`];
  if (insecure) parts.push('-k');
  if (user) parts.push(`-u ${shellQuote(user)}`);
  parts.push(shellQuote(url));
  if (body) parts.push(`-H 'Content-Type: application/${ndjson ? 'x-ndjson' : 'json'}'`, `--data-binary ${shellQuote(body)}`);
  return parts.join(' ');
}

// ───────────────────────── 자동 완성: 경로 ─────────────────────────

/** 인덱스 이름 없이 부르는 경로. */
const GLOBAL_PATHS = `
_cat/indices?v&s=index|_cat/nodes?v|_cat/shards?v|_cat/health?v|_cat/allocation?v|_cat/aliases?v|_cat/count?v|_cat/templates?v|_cat/thread_pool?v|_cat/pending_tasks?v
_cat/recovery?v&active_only=true|_cat/segments?v|_cat/plugins?v|_cat/repositories?v|_cat/snapshots/|_cat/tasks?v|_cat/fielddata?v|_cat/nodeattrs?v|_cat/cluster_manager?v
_cluster/health|_cluster/stats|_cluster/state|_cluster/settings|_cluster/pending_tasks|_cluster/allocation/explain|_cluster/reroute
_nodes|_nodes/stats|_nodes/hot_threads|_nodes/usage|_tasks?detailed=true|_tasks/_cancel|_stats|_search|_msearch|_count|_mget|_bulk|_reindex|_analyze|_aliases|_alias|_mapping|_settings
_refresh|_flush|_forcemerge|_cache/clear|_field_caps|_validate/query|_search/scroll|_search/point_in_time|_search/pipeline|_scripts/|_render/template
_index_template|_index_template/|_component_template|_component_template/|_template|_data_stream|_data_stream/|_ingest/pipeline|_ingest/pipeline/|_ingest/pipeline/_simulate
_snapshot|_snapshot/|_remote/info|_resolve/index/*
_plugins/_sql|_plugins/_ppl|_plugins/_sql/_explain|_plugins/_ism/policies|_plugins/_ism/explain|_plugins/_security/authinfo|_plugins/_security/api/roles|_plugins/_security/api/internalusers|_plugins/_security/api/rolesmapping
_plugins/_ml/models/_search|_plugins/_ml/stats|_plugins/_knn/stats|_plugins/_alerting/monitors/_search`.trim().split(/[|\n]/);

/** 인덱스 이름 뒤에 붙는 경로. */
const INDEX_PATHS = `_search|_count|_mapping|_settings|_doc/|_doc|_create/|_update/|_bulk|_msearch|_mget|_alias|_aliases|_stats|_segments|_recovery|_refresh|_flush|_forcemerge?max_num_segments=1
_delete_by_query|_update_by_query|_analyze|_field_caps?fields=*|_validate/query?explain=true|_explain/|_termvectors/|_open|_close|_cache/clear|_rollover|_shrink/|_split/|_clone/|_source/|_search/point_in_time?keep_alive=5m`.split(/[|\n]/);

const COMMON_PARAMS = ['filter_path=', 'human', 'pretty', 'error_trace=true'];
const PARAMS = [
  [/^_cat\//, ['v', 'h=', 's=', 'format=json', 'bytes=b', 'time=ms', 'help', 'health=yellow', 'expand_wildcards=all']],
  [/(^|\/)_search$/, ['size=', 'from=', 'q=', 'sort=', '_source=', '_source_includes=', 'track_total_hits=true', 'timeout=10s', 'scroll=1m', 'routing=', 'preference=', 'ignore_unavailable=true', 'expand_wildcards=all', 'request_cache=true', 'typed_keys', 'search_pipeline=']],
  [/(^|\/)_count$/, ['q=', 'ignore_unavailable=true']],
  [/(^|\/)(_doc|_create|_update|_bulk)(\/|$)/, ['refresh=true', 'refresh=wait_for', 'routing=', 'pipeline=', 'timeout=', 'if_seq_no=', 'if_primary_term=']],
  [/(^|\/)(_delete_by_query|_update_by_query|_reindex)$/, ['wait_for_completion=false', 'conflicts=proceed', 'refresh=true', 'slices=auto', 'requests_per_second=', 'scroll_size=']],
  [/^_cluster\/health/, ['level=indices', 'level=shards', 'wait_for_status=green', 'timeout=30s']],
  [/^_cluster\/settings/, ['include_defaults=true', 'flat_settings=true']],
  [/(^|\/)(_settings|_mapping)/, ['flat_settings=true', 'include_defaults=true', 'expand_wildcards=all', 'ignore_unavailable=true']],
  [/^_tasks/, ['detailed=true', 'actions=*search*', 'group_by=none', 'nodes=']],
  [/(^|\/)_forcemerge/, ['max_num_segments=1', 'only_expunge_deletes=true']],
  [/^_nodes/, ['filter_path=', 'level=indices', 'threads=3']],
];

/**
 * 요청 첫 줄의 경로를 `typed`까지 적었을 때 이어 적을 수 있는 것: { from, items: [{ label, kind, detail }] }(`from`은 `typed` 안의 자리).
 * `names`는 { indices: [...], aliases: [...] }.
 */
export function completePath(typed, names) {
  const question = typed.indexOf('?');
  if (question >= 0) {
    const path = typed.slice(0, question).replace(/^\//, '');
    const from = Math.max(typed.lastIndexOf('&'), question) + 1;
    if (typed.slice(from).includes('=')) return null;
    const own = PARAMS.filter(([pattern]) => pattern.test(path)).flatMap(([, list]) => list);
    return { from, items: [...own, ...COMMON_PARAMS.filter((name) => !own.includes(name))].map((label) => ({ label, kind: 'property' })) };
  }
  const lead = typed.startsWith('/') ? 1 : 0;
  const slash = typed.indexOf('/', lead);
  const first = slash < 0 ? typed.slice(lead) : typed.slice(lead, slash);
  if (slash >= 0 && first && !first.startsWith('_')) return { from: slash + 1, items: INDEX_PATHS.map((label) => ({ label, kind: 'method' })) };
  if (slash >= 0 && first === '_all') return { from: slash + 1, items: INDEX_PATHS.map((label) => ({ label, kind: 'method' })) };
  const items = first.includes(',') ? [] : GLOBAL_PATHS.map((label) => ({ label, kind: 'method' }));
  if (slash >= 0) return { from: lead, items };
  // `a,b`처럼 이어 적은 인덱스 이름은 마지막 것만 바꾼다.
  const from = lead + first.lastIndexOf(',') + 1;
  const hidden = typed.slice(from).startsWith('.');
  for (const name of names.aliases || []) items.push({ label: name, kind: 'interface', detail: '별칭' });
  for (const name of names.indices || []) if (hidden || !name.startsWith('.')) items.push({ label: name, kind: 'variable', detail: '인덱스' });
  return { from, items };
}

// ───────────────────────── 자동 완성: 본문 ─────────────────────────

/**
 * 본문의 커서 앞(`before`)을 읽어 어디에 있는지 돌려준다:
 *   keys — 바깥부터 지나온 열쇠 이름들(배열은 건너뛴다), value — 지금 값을 적는 자리면 그 열쇠(열쇠를 적는 자리면 null),
 *   inArray — 배열 안인지, quoted — 따옴표 안인지, from — 지금 적는 낱말의 시작(따옴표 뒤), seen — 이 객체에 이미 적은 열쇠들
 */
export function contextAt(before) {
  const stack = [];
  let last = null;
  for (const token of tokenize(before)) {
    const top = stack[stack.length - 1];
    if (token.kind === 'comment') { last = token; continue; }
    if (token.kind === 'open') stack.push({ array: token.text === '[', key: null, name: top ? (top.array ? null : top.key) : null, seen: new Set(), value: false });
    else if (token.kind === 'close') { stack.pop(); const outer = stack[stack.length - 1]; if (outer) outer.value = true; } else if (top && token.kind === 'comma') { if (!top.array) top.key = null; top.value = false; } else if (top && token.kind === 'colon') top.value = true;
    else if (top && !top.array && !top.value && token.kind === 'string' && !token.open) { top.key = token.text.slice(1, -1); top.seen.add(top.key); }
    last = token;
  }
  const inComment = last?.kind === 'comment' && !(last.block && last.text.endsWith('*/')) && !before.slice(last.to).includes('\n');
  if (!stack.length || inComment || (last?.kind === 'triple' && last.open)) return null;
  const top = stack[stack.length - 1];
  const quoted = last?.kind === 'string' && !!last.open && last.to === before.length;
  const word = quoted ? null : /[^\s{}[\],:"]*$/.exec(before);
  // 값을 다 적은 뒤(쉼표 앞)에는 적을 것이 없다.
  const done = !quoted && (last?.kind === 'close' || (last?.kind === 'string' && !last.open) || (last?.kind === 'word' && last.to !== before.length));
  if (done) return null;
  const keys = stack.map((frame) => frame.name).filter((name) => name != null);
  return {
    keys,
    value: top.array ? keys[keys.length - 1] ?? '' : top.value ? top.key ?? '' : null,
    inArray: top.array,
    quoted,
    from: quoted ? last.from + 1 : before.length - word[0].length,
    seen: top.seen,
  };
}

// 문법: 이름 → { keys: { 열쇠: [넣을 값, 다음 문법] }, any: 아무 이름이나 올 때의 다음 문법, fields: 필드 이름이 온다 }.
// 넣을 값의 ${}는 커서가 놓일 자리다.
const OBJ = '{\n\t${}\n}';
const ARR = '[${}]';
const LIST = '[\n\t{\n\t\t${}\n\t}\n]';
const STR = '"${}"';
const G = {
  search: {
    keys: {
      query: [OBJ, 'query'], size: ['${10}'], from: ['${0}'], sort: [LIST, 'sort'], _source: [ARR, 'fieldList'], aggs: [OBJ, 'aggs'], aggregations: [OBJ, 'aggs'],
      track_total_hits: ['${true}'], highlight: [OBJ, 'highlight'], fields: [ARR, 'fieldList'], post_filter: [OBJ, 'query'], collapse: [OBJ, 'fieldOne'], search_after: [ARR],
      min_score: ['${1.0}'], timeout: ['"${10s}"'], explain: ['${true}'], profile: ['${true}'], docvalue_fields: [ARR, 'fieldList'], stored_fields: [ARR, 'fieldList'],
      script_fields: [OBJ, 'scriptFields'], suggest: [OBJ], rescore: [OBJ, 'rescore'], pit: [OBJ, 'pit'], version: ['${true}'], seq_no_primary_term: ['${true}'], indices_boost: [LIST], ext: [OBJ],
    },
  },
  query: {
    keys: {
      bool: [OBJ, 'bool'], match: [OBJ, 'match'], match_all: ['{}'], match_phrase: [OBJ, 'match'], match_phrase_prefix: [OBJ, 'match'], match_bool_prefix: [OBJ, 'match'], multi_match: [OBJ, 'multiMatch'],
      term: [OBJ, 'term'], terms: [OBJ, 'termsQuery'], range: [OBJ, 'range'], exists: ['{ "field": "${}" }', 'fieldOne'], prefix: [OBJ, 'term'], wildcard: [OBJ, 'term'], regexp: [OBJ, 'term'], fuzzy: [OBJ, 'term'],
      ids: ['{ "values": [${}] }', 'ids'], query_string: [OBJ, 'queryString'], simple_query_string: [OBJ, 'queryString'], nested: [OBJ, 'nested'], has_child: [OBJ, 'nested'], has_parent: [OBJ, 'nested'],
      constant_score: [OBJ, 'constantScore'], function_score: [OBJ, 'functionScore'], dis_max: [OBJ, 'disMax'], boosting: [OBJ, 'boosting'], script_score: [OBJ, 'scriptScore'], script: [OBJ, 'scriptHolder'],
      more_like_this: [OBJ, 'mlt'], knn: [OBJ, 'knn'], neural: [OBJ, 'neural'], hybrid: ['{\n\t"queries": [\n\t\t{\n\t\t\t${}\n\t\t}\n\t]\n}', 'disMax'], geo_distance: [OBJ], geo_bounding_box: [OBJ], intervals: [OBJ], match_none: ['{}'],
    },
  },
  bool: { keys: { must: [LIST, 'query'], filter: [LIST, 'query'], should: [LIST, 'query'], must_not: [LIST, 'query'], minimum_should_match: ['${1}'], boost: ['${1.0}'] } },
  match: { fields: STR, any: 'matchBody' },
  matchBody: { keys: { query: [STR], operator: ['"${and}"'], fuzziness: ['"${AUTO}"'], minimum_should_match: ['"${75%}"'], analyzer: [STR], boost: ['${1.0}'], slop: ['${1}'], zero_terms_query: ['"${all}"'], lenient: ['${true}'] } },
  multiMatch: { keys: { query: [STR], fields: [ARR, 'fieldList'], type: ['"${best_fields}"'], operator: ['"${and}"'], fuzziness: ['"${AUTO}"'], tie_breaker: ['${0.3}'], minimum_should_match: ['"${75%}"'], analyzer: [STR] } },
  term: { fields: STR, any: 'termBody' },
  termBody: { keys: { value: [STR], boost: ['${1.0}'], case_insensitive: ['${true}'], fuzziness: ['"${AUTO}"'], flags: ['"${ALL}"'] } },
  termsQuery: { fields: ARR },
  range: { fields: '{\n\t"gte": ${"now-1d"},\n\t"lte": ${"now"}\n}', any: 'rangeBody' },
  rangeBody: { keys: { gte: [STR], gt: [STR], lte: [STR], lt: [STR], format: ['"${yyyy-MM-dd}"'], time_zone: ['"${+09:00}"'], relation: ['"${INTERSECTS}"'], boost: ['${1.0}'] } },
  ids: { keys: { values: [ARR] } },
  queryString: { keys: { query: [STR], default_field: [STR, 'fieldOne'], fields: [ARR, 'fieldList'], default_operator: ['"${AND}"'], analyze_wildcard: ['${true}'], analyzer: [STR], lenient: ['${true}'] } },
  nested: { keys: { path: [STR], query: [OBJ, 'query'], score_mode: ['"${avg}"'], inner_hits: ['{${}}', 'search'], ignore_unmapped: ['${true}'], type: [STR], parent_type: [STR] } },
  constantScore: { keys: { filter: [OBJ, 'query'], boost: ['${1.0}'] } },
  functionScore: { keys: { query: [OBJ, 'query'], functions: [LIST, 'scoreFunction'], score_mode: ['"${sum}"'], boost_mode: ['"${multiply}"'], max_boost: ['${10}'], min_score: ['${1}'], boost: ['${1.0}'] } },
  scoreFunction: { keys: { filter: [OBJ, 'query'], weight: ['${2}'], field_value_factor: [OBJ, 'fieldOne'], random_score: ['{${}}'], script_score: [OBJ, 'scriptHolder'], gauss: [OBJ], linear: [OBJ], exp: [OBJ] } },
  disMax: { keys: { queries: [LIST, 'query'], tie_breaker: ['${0.7}'] } },
  boosting: { keys: { positive: [OBJ, 'query'], negative: [OBJ, 'query'], negative_boost: ['${0.5}'] } },
  scriptScore: { keys: { query: [OBJ, 'query'], script: [OBJ, 'script'], min_score: ['${1}'] } },
  scriptHolder: { keys: { script: [OBJ, 'script'] } },
  script: { keys: { source: ['"""\n${}\n"""'], lang: ['"${painless}"'], params: [OBJ], id: [STR] } },
  scriptFields: { any: 'scriptHolder' },
  mlt: { keys: { fields: [ARR, 'fieldList'], like: [STR], min_term_freq: ['${1}'], max_query_terms: ['${12}'] } },
  knn: { fields: '{\n\t"vector": [${}],\n\t"k": 10\n}', any: 'knnBody' },
  knnBody: { keys: { vector: [ARR], k: ['${10}'], filter: [OBJ, 'query'], min_score: ['${0.5}'], method_parameters: [OBJ] } },
  neural: { fields: '{\n\t"query_text": "${}",\n\t"k": 10\n}', any: 'neuralBody' },
  neuralBody: { keys: { query_text: [STR], query_image: [STR], model_id: [STR], k: ['${10}'], filter: [OBJ, 'query'] } },
  sort: { fields: '{ "order": "${desc}" }', any: 'sortBody', keys: { _score: ['{ "order": "${desc}" }', 'sortBody'], _doc: ['{ "order": "${asc}" }', 'sortBody'] } },
  sortBody: { keys: { order: ['"${desc}"'], mode: ['"${avg}"'], missing: ['"${_last}"'], unmapped_type: ['"${keyword}"'], nested: [OBJ, 'nested'] } },
  highlight: { keys: { fields: [OBJ, 'highlightFields'], pre_tags: [ARR], post_tags: [ARR], fragment_size: ['${150}'], number_of_fragments: ['${3}'], type: ['"${unified}"'] } },
  highlightFields: { fields: '{${}}' },
  rescore: { keys: { window_size: ['${50}'], query: [OBJ] } },
  pit: { keys: { id: [STR], keep_alive: ['"${5m}"'] } },
  fieldOne: { keys: { field: [STR, 'fieldOne'] } },
  fieldList: {},
  aggs: { any: 'agg' },
  agg: {
    keys: {
      terms: ['{ "field": "${}", "size": 10 }', 'aggTerms'], date_histogram: ['{\n\t"field": "${}",\n\t"calendar_interval": "day",\n\t"time_zone": "+09:00"\n}', 'dateHistogram'], histogram: ['{ "field": "${}", "interval": 10 }', 'histogram'],
      avg: ['{ "field": "${}" }', 'metric'], sum: ['{ "field": "${}" }', 'metric'], min: ['{ "field": "${}" }', 'metric'], max: ['{ "field": "${}" }', 'metric'], stats: ['{ "field": "${}" }', 'metric'], extended_stats: ['{ "field": "${}" }', 'metric'],
      cardinality: ['{ "field": "${}" }', 'metric'], value_count: ['{ "field": "${}" }', 'metric'], percentiles: ['{ "field": "${}" }', 'metric'], percentile_ranks: [OBJ, 'metric'], missing: ['{ "field": "${}" }', 'metric'],
      range: [OBJ, 'aggRange'], date_range: [OBJ, 'aggRange'], filter: [OBJ, 'query'], filters: [OBJ, 'aggFilters'], nested: ['{ "path": "${}" }'], reverse_nested: ['{}'], global: ['{}'], top_hits: ['{ "size": ${3} }', 'search'], composite: [OBJ, 'composite'],
      significant_terms: ['{ "field": "${}" }', 'aggTerms'], rare_terms: ['{ "field": "${}" }', 'aggTerms'], sampler: ['{ "shard_size": ${200} }'], geohash_grid: ['{ "field": "${}" }', 'metric'], geotile_grid: ['{ "field": "${}" }', 'metric'],
      bucket_sort: [OBJ], bucket_script: [OBJ, 'pipelineAgg'], bucket_selector: [OBJ, 'pipelineAgg'], derivative: ['{ "buckets_path": "${}" }', 'pipelineAgg'], cumulative_sum: ['{ "buckets_path": "${}" }', 'pipelineAgg'], avg_bucket: ['{ "buckets_path": "${}" }', 'pipelineAgg'], max_bucket: ['{ "buckets_path": "${}" }', 'pipelineAgg'], sum_bucket: ['{ "buckets_path": "${}" }', 'pipelineAgg'],
      aggs: [OBJ, 'aggs'], aggregations: [OBJ, 'aggs'],
    },
  },
  aggTerms: { keys: { field: [STR, 'fieldOne'], size: ['${10}'], order: ['{ "_count": "${desc}" }', 'aggOrder'], min_doc_count: ['${1}'], missing: [STR], include: [STR], exclude: [STR], shard_size: ['${100}'], script: [OBJ, 'script'] } },
  aggOrder: { keys: { _count: ['"${desc}"'], _key: ['"${asc}"'] } },
  dateHistogram: { keys: { field: [STR, 'fieldOne'], calendar_interval: ['"${day}"'], fixed_interval: ['"${1h}"'], time_zone: ['"${+09:00}"'], format: ['"${yyyy-MM-dd}"'], min_doc_count: ['${0}'], extended_bounds: [OBJ], offset: ['"${+0h}"'], order: ['{ "_key": "${asc}" }', 'aggOrder'] } },
  histogram: { keys: { field: [STR, 'fieldOne'], interval: ['${10}'], min_doc_count: ['${0}'], extended_bounds: [OBJ], offset: ['${0}'] } },
  metric: { keys: { field: [STR, 'fieldOne'], missing: ['${0}'], script: [OBJ, 'script'], percents: [ARR], values: [ARR], precision_threshold: ['${3000}'] } },
  aggRange: { keys: { field: [STR, 'fieldOne'], ranges: ['[\n\t{ "from": ${0}, "to": ${100} }\n]', 'rangeItem'], keyed: ['${true}'], format: ['"${yyyy-MM-dd}"'], time_zone: ['"${+09:00}"'] } },
  rangeItem: { keys: { from: ['${0}'], to: ['${100}'], key: [STR] } },
  aggFilters: { keys: { filters: [OBJ, 'namedQueries'], other_bucket: ['${true}'], other_bucket_key: [STR] } },
  namedQueries: { any: 'query' },
  composite: { keys: { size: ['${100}'], sources: [LIST, 'compositeSource'], after: [OBJ] } },
  compositeSource: { any: 'agg' },
  pipelineAgg: { keys: { buckets_path: [STR], script: [STR], gap_policy: ['"${skip}"'], format: [STR] } },
  queryOnly: { keys: { query: [OBJ, 'query'] } },
  index: { keys: { settings: [OBJ, 'settings'], mappings: [OBJ, 'mappings'], aliases: [OBJ, 'aliasMap'] } },
  indexTemplate: { keys: { index_patterns: ['["${}"]'], template: [OBJ, 'index'], priority: ['${100}'], composed_of: [ARR], data_stream: ['{}'], version: ['${1}'], _meta: [OBJ] } },
  componentTemplate: { keys: { template: [OBJ, 'index'], version: ['${1}'], _meta: [OBJ] } },
  settings: { keys: { number_of_shards: ['${1}'], number_of_replicas: ['${1}'], refresh_interval: ['"${1s}"'], index: [OBJ, 'settings'], analysis: [OBJ, 'analysis'], 'index.knn': ['${true}'], max_result_window: ['${10000}'], default_pipeline: [STR], 'index.mapping.total_fields.limit': ['${1000}'], 'index.blocks.write': ['${true}'], 'index.blocks.read_only_allow_delete': ['${null}'] } },
  analysis: { keys: { analyzer: [OBJ, 'analyzerMap'], tokenizer: [OBJ], filter: [OBJ], char_filter: [OBJ], normalizer: [OBJ] } },
  analyzerMap: { any: 'analyzer' },
  analyzer: { keys: { type: ['"${custom}"'], tokenizer: ['"${standard}"'], filter: ['["${lowercase}"]'], char_filter: [ARR] } },
  mappings: { keys: { properties: [OBJ, 'properties'], dynamic: ['${true}'], _source: [OBJ], dynamic_templates: [LIST], _routing: [OBJ], date_detection: ['${false}'] } },
  properties: { any: 'field', fields: '{ "type": "${keyword}" }' },
  field: { keys: { type: ['"${keyword}"'], fields: ['{\n\t"keyword": { "type": "keyword", "ignore_above": 256 }\n}', 'properties'], properties: [OBJ, 'properties'], analyzer: ['"${standard}"'], search_analyzer: ['"${standard}"'], index: ['${false}'], format: ['"${strict_date_optional_time||epoch_millis}"'], ignore_above: ['${256}'], null_value: [STR], copy_to: [STR], doc_values: ['${false}'], store: ['${true}'], dimension: ['${768}'], method: [OBJ], enabled: ['${false}'] } },
  aliasMap: { any: 'aliasBody' },
  aliasBody: { keys: { filter: [OBJ, 'query'], is_write_index: ['${true}'], routing: [STR] } },
  aliases: { keys: { actions: [LIST, 'aliasAction'] } },
  aliasAction: { keys: { add: ['{ "index": "${}", "alias": "${}" }', 'aliasTarget'], remove: ['{ "index": "${}", "alias": "${}" }', 'aliasTarget'], remove_index: ['{ "index": "${}" }', 'aliasTarget'] } },
  aliasTarget: { keys: { index: [STR], alias: [STR], indices: [ARR], aliases: [ARR], filter: [OBJ, 'query'], is_write_index: ['${true}'], routing: [STR] } },
  reindex: { keys: { source: ['{\n\t"index": "${}"\n}', 'reindexSource'], dest: ['{\n\t"index": "${}"\n}', 'reindexDest'], script: [OBJ, 'script'], conflicts: ['"${proceed}"'], max_docs: ['${1000}'] } },
  reindexSource: { keys: { index: [STR], query: [OBJ, 'query'], _source: [ARR, 'fieldList'], size: ['${1000}'], remote: [OBJ], sort: [LIST, 'sort'] } },
  reindexDest: { keys: { index: [STR], op_type: ['"${create}"'], pipeline: [STR], routing: [STR] } },
  byQuery: { keys: { query: [OBJ, 'query'], script: [OBJ, 'script'], max_docs: ['${1000}'], conflicts: ['"${proceed}"'] } },
  update: { keys: { doc: [OBJ], script: [OBJ, 'script'], doc_as_upsert: ['${true}'], upsert: [OBJ], detect_noop: ['${false}'], _source: ['${true}'] } },
  analyze: { keys: { analyzer: ['"${standard}"'], text: [STR], field: [STR, 'fieldOne'], tokenizer: ['"${standard}"'], filter: [ARR], char_filter: [ARR], explain: ['${true}'], normalizer: [STR] } },
  clusterSettings: { keys: { persistent: [OBJ, 'clusterKeys'], transient: [OBJ, 'clusterKeys'] } },
  clusterKeys: {
    keys: {
      'cluster.routing.allocation.enable': ['"${all}"'], 'cluster.routing.allocation.disk.threshold_enabled': ['${true}'], 'cluster.routing.allocation.disk.watermark.low': ['"${85%}"'], 'cluster.routing.allocation.disk.watermark.high': ['"${90%}"'], 'cluster.routing.allocation.disk.watermark.flood_stage': ['"${95%}"'],
      'cluster.routing.allocation.exclude._name': [STR], 'cluster.routing.rebalance.enable': ['"${all}"'], 'cluster.max_shards_per_node': ['${1000}'], 'cluster.blocks.create_index': ['${null}'], 'cluster.blocks.read_only': ['${null}'], 'action.auto_create_index': ['${false}'], 'action.destructive_requires_name': ['${true}'],
      'indices.recovery.max_bytes_per_sec': ['"${40mb}"'], 'search.max_buckets': ['${65535}'], 'logger.org.opensearch': ['"${INFO}"'],
    },
  },
  explainShard: { keys: { index: [STR], shard: ['${0}'], primary: ['${true}'] } },
  sql: { keys: { query: ['"${SELECT * FROM }"'], fetch_size: ['${100}'], parameters: [ARR], cursor: [STR] } },
  ppl: { keys: { query: ['"${source=}"'] } },
  mget: { keys: { docs: [LIST], ids: [ARR] } },
  scroll: { keys: { scroll: ['"${1m}"'], scroll_id: [STR] } },
  snapshot: { keys: { indices: [STR], include_global_state: ['${false}'], ignore_unavailable: ['${true}'], rename_pattern: [STR], rename_replacement: [STR], partial: ['${false}'] } },
  repository: { keys: { type: ['"${fs}"'], settings: [OBJ] } },
  pipeline: { keys: { description: [STR], processors: [LIST, 'processor'], on_failure: [LIST, 'processor'], version: ['${1}'] } },
  processor: { keys: { set: ['{ "field": "${}", "value": "${}" }'], remove: ['{ "field": "${}" }'], rename: ['{ "field": "${}", "target_field": "${}" }'], date: ['{ "field": "${}", "formats": ["ISO8601"] }'], grok: ['{ "field": "message", "patterns": ["${}"] }'], json: ['{ "field": "${}" }'], script: [OBJ, 'script'], convert: ['{ "field": "${}", "type": "${integer}" }'], split: ['{ "field": "${}", "separator": "," }'], lowercase: ['{ "field": "${}" }'], trim: ['{ "field": "${}" }'], drop: ['{}'], text_embedding: [OBJ] } },
};

/** 요청에 맞는 본문의 첫 문법. */
export function bodyRoot(method, path) {
  const parts = path.split('?')[0].split('/').filter(Boolean);
  const indexed = parts.length > 0 && (!parts[0].startsWith('_') || parts[0] === '_all');
  const rest = (indexed ? parts.slice(1) : parts).join('/');
  if (indexed && !rest) return method === 'PUT' ? 'index' : null;
  const rules = [
    [/^_search$|^_msearch/, 'search'], [/^_search\/scroll/, 'scroll'], [/^_count$|^_validate\/query|^_explain\//, 'queryOnly'], [/^_delete_by_query|^_update_by_query/, 'byQuery'],
    [/^_update\//, 'update'], [/^_reindex/, 'reindex'], [/^_aliases/, 'aliases'], [/^_alias(es)?\//, 'aliasBody'], [/^_mapping/, 'mappings'], [/^_settings/, 'settings'], [/^_analyze/, 'analyze'], [/^_mget/, 'mget'],
    [/^_cluster\/settings/, 'clusterSettings'], [/^_cluster\/allocation\/explain/, 'explainShard'], [/^_index_template\//, 'indexTemplate'], [/^_component_template\//, 'componentTemplate'],
    [/^_(plugins|opendistro)\/_sql|^_sql/, 'sql'], [/^_(plugins|opendistro)\/_ppl/, 'ppl'], [/^_ingest\/pipeline\//, 'pipeline'], [/^_snapshot\/[^/]+$/, 'repository'], [/^_snapshot\/[^/]+\//, 'snapshot'],
  ];
  return rules.find(([pattern]) => pattern.test(rest))?.[1] || null;
}

/** 값이 정해져 있는 열쇠. */
const VALUES = {
  order: ['asc', 'desc'], operator: ['and', 'or'], default_operator: ['AND', 'OR'], calendar_interval: ['minute', 'hour', 'day', 'week', 'month', 'quarter', 'year'], fixed_interval: ['30s', '1m', '10m', '1h', '1d'],
  score_mode: ['avg', 'sum', 'max', 'min', 'multiply', 'first', 'none'], boost_mode: ['multiply', 'replace', 'sum', 'avg', 'max', 'min'], fuzziness: ['AUTO', '0', '1', '2'], time_zone: ['+09:00', 'Asia/Seoul', 'UTC'], conflicts: ['proceed', 'abort'],
  op_type: ['create', 'index'], tokenizer: ['standard', 'whitespace', 'keyword', 'ngram', 'edge_ngram', 'nori_tokenizer'], analyzer: ['standard', 'simple', 'whitespace', 'keyword', 'nori'], search_analyzer: ['standard', 'keyword', 'nori'],
  mode: ['avg', 'min', 'max', 'sum', 'median'], missing: ['_last', '_first'], lang: ['painless', 'expression', 'mustache'], gap_policy: ['skip', 'insert_zeros'],
  'cluster.routing.allocation.enable': ['all', 'primaries', 'new_primaries', 'none'], 'cluster.routing.rebalance.enable': ['all', 'primaries', 'replicas', 'none'],
};
const FIELD_TYPES = ['keyword', 'text', 'long', 'integer', 'short', 'byte', 'double', 'float', 'half_float', 'scaled_float', 'boolean', 'date', 'date_nanos', 'object', 'nested', 'ip', 'geo_point', 'geo_shape', 'binary', 'completion', 'search_as_you_type', 'flat_object', 'knn_vector', 'alias', 'join', 'wildcard', 'integer_range', 'long_range', 'date_range'];
const WORDS = { dynamic: ['true', 'false', 'strict'], track_total_hits: ['true', 'false'], explain: ['true', 'false'], profile: ['true', 'false'], index: ['true', 'false'], doc_values: ['true', 'false'], is_write_index: ['true', 'false'], 'cluster.blocks.create_index': ['null', 'true'], 'cluster.blocks.read_only': ['null', 'true'], 'index.blocks.write': ['true', 'false', 'null'], 'index.blocks.read_only_allow_delete': ['null'] };

/** 지나온 열쇠들을 따라가 지금 자리의 문법을 찾는다. 모르는 자리면 null. */
function grammarAt(root, keys) {
  let node = G[root] || null;
  let name = root;
  for (const key of keys) {
    if (!node) return null;
    const own = node.keys && Object.hasOwn(node.keys, key) ? node.keys[key][1] : undefined;
    name = own ?? node.any;
    node = name ? G[name] : null;
  }
  return node && { node, name };
}

/**
 * 본문의 커서 자리에서 적을 수 있는 것: { from, items: [{ label, kind, detail, insert, key }] } 또는 null.
 *   insert — 열쇠면 값의 틀(`${}`가 커서 자리), 값이면 넣을 글. key — 열쇠인지(따옴표와 `: 값`을 함께 넣는다).
 * `fields`는 그 인덱스의 필드 [{ name, type }], `names`는 인덱스·별칭 이름.
 */
export function completeBody(method, path, before, { fields = [], names = {} } = {}) {
  const root = bodyRoot(method, path);
  const at = contextAt(before);
  if (!root || !at) return null;
  if (at.value === null) {
    const found = grammarAt(root, at.keys);
    if (!found) return null;
    const items = Object.entries(found.node.keys || {}).filter(([label]) => !at.seen.has(label)).map(([label, [insert]]) => ({ label, kind: 'property', insert, key: true }));
    if (found.node.fields) for (const field of fields) if (!at.seen.has(field.name)) items.push({ label: field.name, kind: 'variable', detail: field.type, insert: found.node.fields, key: true });
    return items.length ? { from: at.from, items } : null;
  }
  const key = at.value;
  const holder = at.inArray ? at.keys.slice(0, -1) : at.keys;
  const inside = grammarAt(root, holder);
  const next = inside?.node.keys?.[key]?.[1];
  let items = [];
  if (key === 'field' || key === 'default_field' || next === 'fieldList' || next === 'fieldOne') items = fields.map((field) => ({ label: field.name, kind: 'variable', detail: field.type }));
  else if (next === 'sort' && at.inArray) items = [{ label: '_score', kind: 'variable' }, ...fields.map((field) => ({ label: field.name, kind: 'variable', detail: field.type }))];
  else if (key === 'type' && inside?.name === 'field') items = FIELD_TYPES.map((label) => ({ label, kind: 'type' }));
  else if ((key === 'index' || key === 'indices') && /^(reindex|alias|explainShard)/.test(inside?.name || '')) items = [...(names.indices || []), ...(names.aliases || [])].map((label) => ({ label, kind: 'variable' }));
  else if (Object.hasOwn(VALUES, key)) items = VALUES[key].map((label) => ({ label, kind: 'enum' }));
  if (!items.length && !at.quoted && Object.hasOwn(WORDS, key)) return { from: at.from, items: WORDS[key].map((label) => ({ label, kind: 'constant', bare: true })) };
  return items.length ? { from: at.from, items } : null;
}

/** 매핑(`GET 인덱스/_mapping`의 답)에서 필드 이름과 종류를 뽑는다. 여러 인덱스면 합친다. */
export function fieldsOf(mapping) {
  const out = new Map();
  const walk = (properties, prefix) => {
    for (const [name, field] of Object.entries(properties || {})) {
      const full = prefix + name;
      if (field.type || !field.properties) out.set(full, field.type || 'object');
      if (field.properties) walk(field.properties, `${full}.`);
      if (field.fields) walk(field.fields, `${full}.`);
    }
  };
  for (const index of Object.values(mapping || {})) walk(index?.mappings?.properties, '');
  return [...out].map(([name, type]) => ({ name, type })).sort((a, b) => (a.name < b.name ? -1 : 1));
}
