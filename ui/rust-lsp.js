// Rust 프로젝트의 LSP 클라이언트: 앱(rust_ide.rs)이 중계하는 rust-analyzer와 JSON-RPC로 말한다.
//
// 앱은 서버의 메시지를 글 그대로(UTF-8 바이트) 채널로 넘기고, 여기서 보낸 글에 머리(Content-Length)를 씌워 서버에 쓴다.
// 이 파일은 화면(CodeMirror)을 모른다: 위치 변환은 CodeMirror의 Text처럼 lineAt(offset)·line(n)·lines·length를 가진 문서면 된다.
//
// ── 쓰는 법 ──
//   const lsp = createLsp({ invoke, Channel, root, settings, onExit });
//   lsp.use(feature)                     // 시작 전에: 기능을 더한다(아래 "기능 더하기")
//   await lsp.start()                    // 서버를 띄우고 initialize → initialized
//   lsp.on('textDocument/publishDiagnostics', (params) => …)   // 알림 받기(여럿 붙일 수 있다. 떼는 함수를 돌려준다)
//   lsp.onRequest('workspace/configuration', (params) => 답)  // 서버가 묻는 요청에 답하기(하나만)
//   const answer = await lsp.request('textDocument/hover', params, { signal, timeout })
//   const answer = await lsp.requestFor(uri, method, params)  // 그 문서의 판이 그사이 바뀌면 StaleError로 버린다
//   lsp.notify(method, params)
//   lsp.didOpen(uri, languageId, text) / didChange(uri, contentChanges) / didSave(uri) / didClose(uri) / version(uri)
//   lsp.updateSettings(patch)            // 설정을 바꾸고 서버에 다시 읽게 한다(workspace/didChangeConfiguration)
//   lsp.progress()                       // 지금 진행 중인 일들 [{ token, title, message, percentage }]
//   await lsp.stop()                     // shutdown → exit → 앱이 남은 프로세스를 치운다
//   lsp.state                            // 'idle' | 'starting' | 'ready' | 'stopping' | 'stopped' | 'dead'
//
// ── 기능 더하기(2단계) ──
//   lsp.use({ capabilities: { textDocument: { hover: { contentFormat: ['markdown', 'plaintext'] } } },
//             notifications: { 'method': fn }, requests: { 'method': fn } })
//   기능 선언은 시작 전에 깊게 합친다. 실제로 구현한 기능만 선언한다(정직하게). 지금(1단계) 선언하는 것은 BASE_CAPABILITIES뿐이다.
//
// 보안: 서버가 보내는 글(진단, 메시지)은 신뢰할 수 없는 입력이다. 여기서는 데이터로만 다루고, 화면에 넣는 쪽이 textContent로 넣는다.

/** JSON-RPC·LSP 오류 번호. */
export const CODES = { ParseError: -32700, InvalidRequest: -32600, MethodNotFound: -32601, InternalError: -32603, RequestCancelled: -32800, ContentModified: -32801, ServerCancelled: -32802 };

export class LspError extends Error {
  constructor(code, message, data) {
    super(message);
    this.code = code;
    this.data = data;
  }
}

/** 응답이 왔지만 그사이 문서가 바뀌어 쓸 수 없는 답(requestFor). */
export class StaleError extends LspError {
  constructor() { super(CODES.ContentModified, '문서가 바뀌어 응답을 사용하지 않았습니다'); }
}

/** 1단계에서 실제로 구현한 클라이언트 기능. 2단계는 use()로 더한다. */
export const BASE_CAPABILITIES = {
  general: { positionEncodings: ['utf-16'] },
  workspace: {
    // 서버가 설정을 물어 오면(workspace/configuration) 답한다. 설정을 바꾸면 didChangeConfiguration으로 알린다.
    configuration: true,
    didChangeConfiguration: { dynamicRegistration: false },
  },
  textDocument: {
    synchronization: { dynamicRegistration: false, willSave: false, willSaveWaitUntil: false, didSave: true },
    // 진단: 밑줄·여백 표시·[문제] 창. 태그(1: 쓰지 않는 코드는 흐리게, 2: 낡은 것은 취소선)를 그린다.
    publishDiagnostics: { relatedInformation: false, versionSupport: false, codeDescriptionSupport: false, dataSupport: false, tagSupport: { valueSet: [1, 2] } },
  },
  window: { workDoneProgress: true },
  // rust-analyzer의 확장: 서버 상태(experimental/serverStatus)를 받아 도구 줄에 보인다.
  experimental: { serverStatusNotification: true },
};

const isObject = (value) => value && typeof value === 'object' && !Array.isArray(value);
/** 깊게 합친다(배열은 덮어쓴다). 새 객체를 돌려준다. */
export function merge(base, extra) {
  const out = { ...base };
  for (const [key, value] of Object.entries(extra || {})) out[key] = isObject(value) && isObject(out[key]) ? merge(out[key], value) : value;
  return out;
}

// ───────────────────────── 경로 ↔ URI ─────────────────────────

/** Windows 경로 → file URI(`C:\a b\x.rs` → `file:///C:/a%20b/x.rs`). 공유 폴더(`\\서버\공유`)는 `file://서버/공유`. */
export function pathToUri(path) {
  const plain = String(path).replace(/\\/g, '/');
  const encode = (part) => part.split('/').map((seg, i) => (i === 0 && /^[A-Za-z]:$/.test(seg) ? seg : encodeURIComponent(seg))).join('/');
  if (plain.startsWith('//')) {
    const [host, ...rest] = plain.slice(2).split('/');
    return `file://${host}/${rest.map(encodeURIComponent).join('/')}`;
  }
  return `file:///${encode(plain.replace(/^\/+/, ''))}`;
}

/** file URI → Windows 경로(드라이브 글자는 대문자). file이 아니면 null. */
export function uriToPath(uri) {
  const match = /^file:\/\/([^/]*)(\/.*)?$/i.exec(String(uri));
  if (!match) return null;
  let path;
  try { path = decodeURIComponent(match[2] || '/'); } catch { path = match[2] || '/'; }
  if (match[1] && match[1].toLowerCase() !== 'localhost') path = `\\\\${match[1]}${path.replace(/\//g, '\\')}`;
  else path = path.replace(/^\/([A-Za-z]):/, (_, letter) => `${letter.toUpperCase()}:`).replace(/\//g, '\\');
  // 서버가 준 주소에 "."·".." 마디가 있으면 받지 않는다(프로젝트 안처럼 보이는 경로로 밖을 가리키는 것을 막는다).
  // 프로젝트 안인지 견주는 검사(within)는 글자 앞부분만 보므로, 여기서 막지 않으면 src\..\..\다른곳 이 통과한다.
  // 공유 폴더 주소(`\\서버\공유\…`)도 같다(앞의 빈 마디 둘은 `\\`의 것).
  if (path.split('\\').some((part) => part === '.' || part === '..')) return null;
  return path;
}

/** 경로를 견줄 열쇠(구분자·대소문자를 맞춘 것). */
export const pathKey = (path) => String(path).replace(/\//g, '\\').replace(/\\+$/, '').toLowerCase();

// ───────────────────────── 위치(UTF-16) ─────────────────────────
// CodeMirror의 문서 위치는 JS 문자열과 같은 UTF-16 단위다. 서버와는 positionEncoding 'utf-16'(기본)으로 맞췄으므로 줄 안의 글자 수를 그대로 쓴다.

/** 문서 안의 위치(UTF-16) → LSP 위치 { line, character }(둘 다 0부터). */
export function toPosition(doc, offset) {
  const at = Math.max(0, Math.min(doc.length, offset));
  const line = doc.lineAt(at);
  return { line: line.number - 1, character: at - line.from };
}

/** LSP 위치 → 문서 안의 위치. 줄·글자가 문서 밖이면 가장 가까운 곳으로 맞춘다(LSP의 규칙). */
export function toOffset(doc, position) {
  const lineNo = Math.floor(Number(position?.line) || 0);
  if (lineNo < 0) return 0;
  if (lineNo >= doc.lines) return doc.length;
  const line = doc.line(lineNo + 1);
  return Math.min(line.to, line.from + Math.max(0, Math.floor(Number(position?.character) || 0)));
}

/**
 * CodeMirror의 변경(ChangeSet) → LSP 증분 변경 목록. 범위는 모두 바뀌기 전 문서(startDoc) 기준이고, 뒤쪽 변경부터 늘어놓는다:
 * LSP는 목록을 차례대로 적용하므로, 뒤에서부터 적용하면 앞쪽 범위가 밀리지 않는다.
 */
export function toContentChanges(startDoc, changes) {
  const out = [];
  const unit = (at) => (at >= 0 && at < startDoc.length ? startDoc.sliceString(at, at + 1).charCodeAt(0) : 0);
  const high = (code) => code >= 0xd800 && code <= 0xdbff;
  const low = (code) => code >= 0xdc00 && code <= 0xdfff;
  changes.iterChanges((fromA, toA, _fromB, _toB, inserted) => {
    let text = inserted.toString();
    // 변경의 끝이 서로게이트 쌍(이모지 등)을 반으로 가르면 서버가 위치를 UTF-8로 바꾸지 못하고, 짝 없는 서로게이트가 든 글은
    // JSON으로 읽지 못해 서버가 죽는다(malformed LSP payload). 갈린 쪽의 바뀌지 않은 반쪽을 범위와 글에 함께 넣어 글자 경계에 맞춘다.
    if (fromA > 0 && high(unit(fromA - 1)) && low(unit(fromA))) { fromA -= 1; text = startDoc.sliceString(fromA, fromA + 1) + text; }
    else if (fromA > 0 && high(unit(fromA - 1)) && fromA === toA && low(text.charCodeAt(0))) { fromA -= 1; text = startDoc.sliceString(fromA, fromA + 1) + text; }
    if (toA < startDoc.length && low(unit(toA)) && high(unit(toA - 1))) { text += startDoc.sliceString(toA, toA + 1); toA += 1; }
    out.push({ range: { start: toPosition(startDoc, fromA), end: toPosition(startDoc, toA) }, text: wellFormed(text) });
  });
  return out.reverse();
}

/** 짝 없는 서로게이트를 U+FFFD로 바꾼다(길이는 같다: 위치가 밀리지 않는다). 서버로 보내는 글은 모두 이것을 거친다. */
export function wellFormed(text) {
  const value = String(text);
  if (typeof value.toWellFormed === 'function') return value.toWellFormed();
  return value.replace(/[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/g, '�');
}

// ───────────────────────── 진행 표시 ─────────────────────────

/** rust-analyzer가 보내는 진행 제목을 화면 글로. 모르는 제목은 그대로. */
const TITLES = {
  indexing: '인덱싱', fetching: '프로젝트 정보 읽기', 'building cratégraph': '크레이트 그래프 생성', 'building crategraph': '크레이트 그래프 생성',
  'building build-artifacts': '빌드 스크립트 실행', 'loading proc-macros': '매크로 불러오기', 'roots scanned': '파일 스캔',
  'cargo check': '검사(cargo check)', 'cargo clippy': '검사(cargo clippy)',
};
export const progressTitle = (title) => TITLES[String(title || '').trim().toLowerCase()] || String(title || '');

// ───────────────────────── 클라이언트 ─────────────────────────

/**
 * LSP 클라이언트를 만든다.
 *   invoke, Channel — Tauri
 *   root — 프로젝트 뿌리 폴더(서버를 그 폴더에서 띄우고 rootUri로 알린다)
 *   settings — 서버 설정(기본: initializationOptions이자 workspace/configuration의 답. rust-analyzer는 그대로 쓴다)
 *   launch(channel) — 서버를 띄우는 앱 명령을 부른다(기본: rust_lsp_start). { handle, pid, path, version … }을 돌려주는 약속
 *   initialize — initialize 요청에 더할 것(예: Java의 initializationOptions·workspaceFolders). initializationOptions를 주면 settings 대신 그것을 보낸다
 *   configuration(item) — workspace/configuration의 항목 하나에 대한 답(기본: section이 rust-analyzer면 settings, 아니면 null)
 *   onExit({ code, stderr, expected }) — 서버가 끝났다(expected: stop()으로 끝낸 것)
 *   onLog(text) — 문제 확인용 기록(없어도 된다)
 * 앱이 같은 채널로 보내는 알림({"$cypher":"exit"} 밖의 것, 예: Java의 파일 감시 {"$cypher":"files"})은 '$cypher/<이름>' 알림으로 전한다.
 */
export function createLsp({ invoke, Channel, root, settings = {}, launch = null, initialize = null, configuration = null, onExit = () => {}, onLog = () => {} }) {
  let capabilities = BASE_CAPABILITIES;
  let handle = null;
  let nextId = 1;
  const pending = new Map();      // 번호 → { resolve, reject, method, timer }
  const listeners = new Map();    // 알림 이름 → Set<fn>
  const answerers = new Map();    // 서버 요청 이름 → fn(params) → 답(약속이어도 된다)
  const docs = new Map();         // uri → { version, languageId }
  const tasks = new Map();        // 진행 토큰 → { token, title, message, percentage }
  let outbox = [];                // 보낼 메시지(글). 한 번에 하나의 invoke로 차례를 지켜 보낸다
  let sending = null;             // 보내는 중인 약속
  let expectedExit = false;
  const decoder = new TextDecoder();

  const lsp = {
    state: 'idle',
    /** 서버가 initialize에 답한 기능. */
    serverCapabilities: null,
    serverInfo: null,
    /** 띄운 서버의 경로·판 번호·PID(앱이 알려 준 것). */
    process: null,
    root,
    settings,
  };

  const emit = (method, params) => {
    for (const fn of listeners.get(method) || []) {
      try { fn(params); } catch (err) { onLog(`알림 처리 오류(${method}): ${err}`); }
    }
  };

  // ── 보내기: 차례를 지키려고 앞의 invoke가 끝난 뒤에 쌓인 것을 한꺼번에 보낸다 ──
  function post(message) {
    if (handle == null) return;
    outbox.push(JSON.stringify(message));
    if (!sending) sending = drain();
  }
  async function drain() {
    try {
      while (outbox.length && handle != null) {
        const batch = outbox;
        outbox = [];
        await invoke('rust_lsp_send', { handle, messages: batch }).catch((err) => onLog(`보내지 못함: ${err}`));
      }
    } finally {
      sending = null;
    }
  }

  // ── 받기 ──
  function receive(data) {
    let message;
    try {
      const bytes = data instanceof ArrayBuffer ? new Uint8Array(data) : Array.isArray(data) ? Uint8Array.from(data) : data;
      message = JSON.parse(typeof bytes === 'string' ? bytes : decoder.decode(bytes));
    } catch (err) {
      onLog(`메시지를 읽지 못했습니다: ${err}`);
      return;
    }
    if (!message || typeof message !== 'object') return;
    if (message.$cypher === 'exit') return exited(message);
    if (typeof message.$cypher === 'string') return emit(`$cypher/${message.$cypher}`, message);
    if ('method' in message && 'id' in message) return answer(message);
    if ('method' in message) return notified(message);
    if ('id' in message) return responded(message);
  }

  function responded(message) {
    const waiter = pending.get(message.id);
    if (!waiter) return; // 취소했거나 시간이 지나 버린 요청
    pending.delete(message.id);
    clearTimeout(waiter.timer);
    if (message.error) waiter.reject(new LspError(message.error.code, message.error.message || '오류', message.error.data));
    else waiter.resolve(message.result ?? null);
  }

  async function answer(message) {
    const fn = answerers.get(message.method);
    if (!fn) {
      post({ jsonrpc: '2.0', id: message.id, error: { code: CODES.MethodNotFound, message: `지원하지 않는 요청: ${message.method}` } });
      return;
    }
    try {
      const result = await fn(message.params);
      post({ jsonrpc: '2.0', id: message.id, result: result ?? null });
    } catch (err) {
      post({ jsonrpc: '2.0', id: message.id, error: { code: err?.code ?? CODES.InternalError, message: String(err?.message || err) } });
    }
  }

  function notified(message) {
    if (message.method === '$/progress') progressed(message.params);
    emit(message.method, message.params);
  }

  function progressed(params) {
    const token = params?.token;
    const value = params?.value;
    if (token == null || !value || typeof value !== 'object') return;
    if (value.kind === 'begin') tasks.set(token, { token, title: String(value.title || ''), message: String(value.message || ''), percentage: value.percentage });
    else if (value.kind === 'report') {
      const task = tasks.get(token) || { token, title: '', message: '' };
      if (value.message != null) task.message = String(value.message);
      if (value.percentage != null) task.percentage = value.percentage;
      tasks.set(token, task);
    } else if (value.kind === 'end') tasks.delete(token);
  }

  function exited(message) {
    const was = lsp.state;
    handle = null;
    outbox = [];
    tasks.clear();
    docs.clear();
    for (const [, waiter] of pending) { clearTimeout(waiter.timer); waiter.reject(new LspError(CODES.InternalError, '분석 서버가 종료되었습니다')); }
    pending.clear();
    const expected = expectedExit || was === 'stopping' || was === 'stopped' || message.stopped === true;
    lsp.state = expected ? 'stopped' : 'dead';
    try { onExit({ code: message.code ?? null, stderr: String(message.stderr || ''), broken: message.broken || null, expected }); } catch { /* 무시 */ }
  }

  // ── 기본 답: 서버가 묻는 것 ──
  answerers.set('workspace/configuration', (params) => (Array.isArray(params?.items) ? params.items : [])
    .map((item) => (configuration ? configuration(item, lsp.settings) ?? null : item?.section === 'rust-analyzer' ? lsp.settings : null)));
  answerers.set('window/workDoneProgress/create', () => null);
  answerers.set('client/registerCapability', () => null);
  answerers.set('client/unregisterCapability', () => null);
  // 다시 그려 달라는 요청은 1단계에서 그릴 것이 없다(2단계가 덮어쓴다).
  for (const method of ['workspace/semanticTokens/refresh', 'workspace/inlayHint/refresh', 'workspace/codeLens/refresh', 'workspace/diagnostic/refresh']) answerers.set(method, () => null);
  answerers.set('window/showMessageRequest', (params) => { emit('window/showMessage', params); return null; });

  Object.assign(lsp, {
    /** 기능을 더한다(시작 전에): { capabilities, notifications: { 이름: fn }, requests: { 이름: fn } }. */
    use(feature) {
      if (feature?.capabilities) capabilities = merge(capabilities, feature.capabilities);
      for (const [method, fn] of Object.entries(feature?.notifications || {})) lsp.on(method, fn);
      for (const [method, fn] of Object.entries(feature?.requests || {})) answerers.set(method, fn);
      return lsp;
    },
    /** 지금 선언할 클라이언트 기능(시험·확인용). */
    capabilities: () => capabilities,

    on(method, fn) {
      if (!listeners.has(method)) listeners.set(method, new Set());
      listeners.get(method).add(fn);
      return () => listeners.get(method)?.delete(fn);
    },
    onRequest(method, fn) { answerers.set(method, fn); },

    /** 요청을 보낸다. signal이 취소되면 $/cancelRequest를 보내고 RequestCancelled로 거절한다(늦게 온 답은 버린다). */
    request(method, params, { signal, timeout } = {}) {
      if (lsp.state !== 'ready' && !(lsp.state === 'starting' && method === 'initialize') && !(lsp.state === 'stopping' && method === 'shutdown')) {
        return Promise.reject(new LspError(CODES.InternalError, '분석 서버가 준비되지 않았습니다'));
      }
      const id = nextId++;
      return new Promise((resolve, reject) => {
        const waiter = { resolve, reject, method, timer: 0 };
        const drop = (error) => {
          if (!pending.has(id)) return;
          pending.delete(id);
          clearTimeout(waiter.timer);
          post({ jsonrpc: '2.0', method: '$/cancelRequest', params: { id } });
          reject(error);
        };
        if (signal?.aborted) return reject(new LspError(CODES.RequestCancelled, '취소함'));
        signal?.addEventListener('abort', () => drop(new LspError(CODES.RequestCancelled, '취소함')), { once: true });
        if (timeout) waiter.timer = setTimeout(() => drop(new LspError(CODES.RequestCancelled, `시간 초과(${method})`)), timeout);
        pending.set(id, waiter);
        post({ jsonrpc: '2.0', id, method, params: params ?? null });
      });
    },

    /** 그 문서에 대한 요청: 답이 올 때 문서의 판이 보낼 때와 다르면 StaleError로 거절한다(늦게 온 답을 낡은 문서에 그리지 않게). */
    async requestFor(uri, method, params, options) {
      const version = docs.get(uri)?.version;
      const result = await lsp.request(method, params, options);
      if (docs.get(uri)?.version !== version) throw new StaleError();
      return result;
    },

    notify(method, params) {
      if (lsp.state === 'ready' || lsp.state === 'starting' || lsp.state === 'stopping') post({ jsonrpc: '2.0', method, params: params ?? null });
    },

    // ── 문서 동기화(증분) ──
    version: (uri) => docs.get(uri)?.version ?? null,
    isOpen: (uri) => docs.has(uri),
    didOpen(uri, languageId, text) {
      if (lsp.state !== 'ready') return false;
      if (docs.has(uri)) return true;
      docs.set(uri, { version: 1, languageId });
      lsp.notify('textDocument/didOpen', { textDocument: { uri, languageId, version: 1, text: wellFormed(text) } });
      return true;
    },
    didChange(uri, contentChanges) {
      const doc = docs.get(uri);
      if (!doc || lsp.state !== 'ready' || !contentChanges.length) return;
      doc.version += 1;
      lsp.notify('textDocument/didChange', { textDocument: { uri, version: doc.version }, contentChanges });
    },
    didSave(uri) {
      if (docs.has(uri)) lsp.notify('textDocument/didSave', { textDocument: { uri } });
    },
    didClose(uri) {
      if (!docs.delete(uri)) return;
      lsp.notify('textDocument/didClose', { textDocument: { uri } });
    },

    /** 설정을 바꾸고 서버가 다시 읽게 한다(서버는 workspace/configuration으로 다시 묻는다). */
    updateSettings(patch) {
      lsp.settings = merge(lsp.settings, patch);
      lsp.notify('workspace/didChangeConfiguration', { settings: null });
    },

    progress: () => [...tasks.values()],

    /** 서버를 띄우고 초기화한다. 서버의 기능을 돌려준다. */
    async start() {
      if (lsp.state !== 'idle') throw new Error('이미 시작한 클라이언트입니다');
      lsp.state = 'starting';
      const channel = new Channel();
      channel.onmessage = receive;
      try {
        lsp.process = await (launch ? launch(channel) : invoke('rust_lsp_start', { root, onMessage: channel }));
      } catch (err) {
        lsp.state = 'dead';
        throw err;
      }
      // 서버가 띄우자마자 끝났거나(exit가 먼저 왔음) 띄우는 사이 멈추라고 했으면(stop()은 handle이 없어 상태만 바꿨다) 여기서 멈춘다.
      // 앱 쪽에는 서버가 떠 있을 수 있으니 끝내게 한다(그러지 않으면 앱이 끝날 때까지 남는다).
      if (lsp.state !== 'starting') {
        await invoke('rust_lsp_stop', { handle: lsp.process.handle }).catch(() => {});
        throw new Error(lsp.state === 'dead' ? '분석 서버가 시작 직후 종료되었습니다' : '분석 서버를 시작하는 중에 중지했습니다');
      }
      handle = lsp.process.handle;
      const rootUri = pathToUri(root);
      const result = await lsp.request('initialize', {
        processId: null, // 앱(Cypher)이 서버의 수명을 직접 다룬다
        clientInfo: { name: 'Cypher' },
        locale: 'ko',
        rootPath: root,
        rootUri,
        capabilities,
        initializationOptions: lsp.settings,
        trace: 'off',
        ...(initialize || {}),
      }, { timeout: 60000 });
      if (lsp.state !== 'starting') throw new Error('분석 서버가 초기화 중에 종료되었습니다');
      lsp.serverCapabilities = result?.capabilities || {};
      lsp.serverInfo = result?.serverInfo || null;
      lsp.state = 'ready';
      lsp.notify('initialized', {});
      return lsp.serverCapabilities;
    },

    /** 서버를 끝낸다: shutdown 요청(잠깐만 기다림) → exit 알림 → 앱이 남은 프로세스를 치운다. */
    async stop() {
      if (handle == null || lsp.state === 'stopping' || lsp.state === 'stopped' || lsp.state === 'dead') {
        if (lsp.state !== 'dead') lsp.state = 'stopped';
        return;
      }
      const was = lsp.state;
      lsp.state = 'stopping';
      expectedExit = true;
      const own = handle;
      if (was === 'ready') await lsp.request('shutdown', null, { timeout: 1500 }).catch(() => {});
      post({ jsonrpc: '2.0', method: 'exit', params: null });
      await (sending || Promise.resolve());
      await invoke('rust_lsp_stop', { handle: own }).catch(() => {});
      for (const [, waiter] of pending) { clearTimeout(waiter.timer); waiter.reject(new LspError(CODES.RequestCancelled, '분석 서버를 종료했습니다')); }
      pending.clear();
      docs.clear();
      tasks.clear();
      lsp.state = 'stopped';
    },
  });
  return lsp;
}
