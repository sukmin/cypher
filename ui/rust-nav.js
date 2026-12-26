// 프로젝트 항목(Rust·Java)의 탐색: 정의·타입 정의·구현으로 가기, 사용처 찾기([찾기 결과] 창), 뒤로·앞으로, 이 파일의 구조, 심벌 찾기, 파일 찾기.
//
// 글쇠는 코드 보기 항목(code.js)과 같다: Ctrl+클릭·F12(·Ctrl+B) 정의로, Ctrl+Alt+B 구현으로, Alt+F7·Shift+F12 사용처,
// Alt+←/→(마우스의 뒤로·앞으로 버튼) 뒤로·앞으로, Ctrl+F12 구조, Ctrl+T 심벌, Ctrl+P 파일, Ctrl+Shift+F12 타입 정의로(IntelliJ의 Ctrl+Shift+B는 앱의 동시 입력 글쇠라 쓰지 않는다).
//
// 서버가 돌려준 위치(URI)는 uriToPath로 경로를 만든 뒤 앱의 경로 검사(rust_stamps·rust_file_read: 프로젝트 안 또는 라이브러리 소스만)를
// 거쳐서 연다. 라이브러리(~/.cargo/registry, rustup의 std 소스)는 읽기 전용 탭으로 열리고, 그 안에서도 다시 정의로 갈 수 있다.

import { EditorView, Prec, keymap, StateField, StateEffect, Decoration } from './vendor/codemirror/cm.js';
import { toOffset, toPosition, uriToPath, StaleError, CODES } from './rust-lsp.js';
import { pick, matchRank } from './rust-pick.js';
import { withoutBom, BOM_ENCODING } from './rust-edit.js';

const MAX_HISTORY = 60;
/** 사용처 찾기에서 줄 글을 읽어 올 파일 수와 보일 곳 수의 한도. */
const MAX_REF_FILES = 200, MAX_REF_HITS = 3000;

/** LSP SymbolKind → [코드 보기의 표식 이름, 화면 이름] */
const SYMBOL = {
  1: ['module', '파일'], 2: ['module', '모듈'], 3: ['module', '네임스페이스'], 4: ['module', '패키지'], 5: ['class', '클래스'], 6: ['method', '메서드'],
  7: ['field', '속성'], 8: ['field', '필드'], 9: ['constructor', '생성자'], 10: ['enum', '열거형'], 11: ['trait', '트레이트'], 12: ['function', '함수'],
  13: ['variable', '변수'], 14: ['constant', '상수'], 15: ['constant', '문자열'], 16: ['constant', '숫자'], 17: ['constant', '불리언'], 18: ['variable', '배열'],
  19: ['impl', 'impl'], 20: ['field', '키'], 21: ['constant', 'null'], 22: ['variant', '열거형 멤버'], 23: ['struct', '구조체'], 24: ['field', '이벤트'],
  25: ['function', '연산자'], 26: ['type', '타입 매개변수'],
};
const ICONS = {
  function: 'ƒ', method: 'ƒ', constructor: 'ƒ', class: 'C', enum: 'E', struct: 'S', trait: 'T', type: 'T', module: 'M',
  constant: 'c', variable: 'v', field: 'f', variant: 'e', impl: 'I',
};
const symbolKind = (kind) => SYMBOL[kind] || ['', '심벌'];

export const NAV_CAPABILITIES = {
  textDocument: {
    definition: { dynamicRegistration: false, linkSupport: true },
    typeDefinition: { dynamicRegistration: false, linkSupport: true },
    implementation: { dynamicRegistration: false, linkSupport: true },
    references: { dynamicRegistration: false },
    documentSymbol: { dynamicRegistration: false, hierarchicalDocumentSymbolSupport: true, symbolKind: { valueSet: Array.from({ length: 26 }, (_, i) => i + 1) } },
  },
  workspace: {
    symbol: { dynamicRegistration: false, symbolKind: { valueSet: Array.from({ length: 26 }, (_, i) => i + 1) } },
  },
};

const GOTO = {
  definition: { method: 'textDocument/definition', cap: 'definitionProvider', name: '정의' },
  typeDefinition: { method: 'textDocument/typeDefinition', cap: 'typeDefinitionProvider', name: '타입 정의' },
  implementation: { method: 'textDocument/implementation', cap: 'implementationProvider', name: '구현' },
};

/**
 * 서버의 답(Location | Location[] | LocationLink[] | null) → [{ uri, path, range(고를 곳), full(전체 범위) }]
 * toPath: URI → 경로(기본 file: URI만. Java는 라이브러리의 jdt: URI도 읽기 전용 탭의 경로로 바꾼다).
 */
export function locationsOf(result, toPath = uriToPath) {
  const list = Array.isArray(result) ? result : result ? [result] : [];
  const out = [];
  for (const loc of list) {
    if (!loc || typeof loc !== 'object') continue;
    const uri = typeof loc.targetUri === 'string' ? loc.targetUri : typeof loc.uri === 'string' ? loc.uri : null;
    const range = loc.targetSelectionRange || loc.targetRange || loc.range;
    const path = uri ? toPath(uri) : null;
    if (!path || !range?.start) continue;
    out.push({ uri, path, range, full: loc.targetRange || loc.range || range });
  }
  return out;
}

// Ctrl을 누른 채 이름 위에 올리면 "누르면 정의로 간다"는 밑줄을 긋는다(서버에 묻지 않고 낱말만 본다).
const setLink = StateEffect.define();
const linkMark = Decoration.mark({ class: 'rust-link' });
const linkField = StateField.define({
  create: () => Decoration.none,
  update(marks, tr) {
    marks = marks.map(tr.changes);
    for (const effect of tr.effects) if (effect.is(setLink)) marks = effect.value ? Decoration.set([linkMark.range(effect.value.from, effect.value.to)]) : Decoration.none;
    return marks;
  },
  provide: (field) => EditorView.decorations.from(field),
});

/**
 * 탐색 기능을 만든다. ide: rust.js가 준 창구(lsp(), tabOf(view), openFile, setStatus, addPane …).
 */
export function createNav(ide) {
  const back = [], forward = [];
  let fileList = null;
  let refs = null; // [찾기 결과] 창에 보일 것: { title, hits: [{ path, line, col, len, text }], note }
  let refsController = null; // 진행 중인 사용처 찾기(새로 찾으면 앞의 것을 취소한다: 서버가 오래 붙잡지 않게 $/cancelRequest)
  /** 서버가 준 URI → 경로(항목이 정한다. 없으면 file: URI만). */
  const toPath = (uri) => (ide.pathOfUri ? ide.pathOfUri(uri) : uriToPath(uri));
  /** 그 파일을 열 수 있는지(디스크의 표 또는 항목이 아는 라이브러리 문서). 없으면 null. */
  const stampOf = async (path) => (ide.stampOf ? ide.stampOf(path)
    : ((await ide.invoke('rust_stamps', { root: ide.root(), paths: [path] }).catch(() => [null]))[0] ?? null));

  const status = (text) => ide.setStatus(text);
  const caps = () => ide.lsp()?.serverCapabilities || {};

  // ── 오간 자리(뒤로·앞으로) ──
  // 자리 = { path, pos, tab }. 열린 탭의 자리는 그 탭의 편집에 따라 옮긴다(extensions의 updateListener).
  // 탭의 이름이 바뀌면 tab.path를 따르고, 닫힌 파일의 이름이 바뀌면 renamed(from, to)로 경로를 바꾼다.
  // 갈 때 열 수 없는 곳(지워진 파일 등)은 건너뛰고, 실제로 옮겨 간 뒤에만 지금 자리를 반대쪽 기록에 넣는다.

  /** 자리의 경로(탭이 아직 열려 있으면 그 탭의 지금 경로). */
  const pathOf = (spot) => {
    if (spot.tab && ide.tabs().includes(spot.tab)) spot.path = spot.tab.path;
    return spot.path;
  };
  const here = () => {
    const tab = ide.current();
    if (!tab?.view) return null;
    return { path: tab.path, pos: tab.view.state.selection.main.head, tab };
  };
  const same = (a, b) => a && b && ide.lower(pathOf(a)) === ide.lower(pathOf(b)) && Math.abs(a.pos - b.pos) < 2;
  function record() {
    const spot = here();
    if (!spot) return;
    if (same(back[back.length - 1], spot)) return;
    back.push(spot);
    if (back.length > MAX_HISTORY) back.shift();
    forward.length = 0;
  }
  /** 탭의 글이 바뀌었다: 그 파일의 기록된 자리를 옮긴다. */
  function moved(tab, update) {
    const open = (spot) => spot.tab && ide.tabs().includes(spot.tab);
    for (const spot of [...back, ...forward]) {
      if (spot.tab === tab || (!open(spot) && ide.lower(spot.path) === tab.key)) {
        spot.tab = tab;
        spot.pos = update.changes.mapPos(Math.min(spot.pos, update.startState.doc.length), -1);
      }
    }
  }
  /** 파일·폴더의 이름이 바뀌었다(닫힌 파일의 기록도 새 경로로). */
  function renamed(from, to) {
    const base = ide.norm(from).length;
    for (const spot of [...back, ...forward]) {
      if (ide.within(from, spot.path)) spot.path = ide.norm(`${to}${ide.norm(spot.path).slice(base)}`);
    }
  }
  let traveling = false;
  async function travel(step) {
    if (traveling) return; // 앞의 것이 파일을 여는 중
    traveling = true;
    try {
      const [from, to] = step < 0 ? [back, forward] : [forward, back];
      const now = here();
      let skipped = 0;
      while (from.length) {
        const spot = from.pop();
        // 지금 자리와 같은 곳은 건너뛴다(같은 곳으로 "돌아가면" 아무 일도 없는 것처럼 보인다).
        if (same(spot, now)) continue;
        const path = pathOf(spot);
        if (!(spot.tab && ide.tabs().includes(spot.tab)) && !ide.tabFor(path)) {
          const stamp = await stampOf(path);
          if (stamp == null) { skipped++; continue; } // 지워진 파일·열 수 없는 곳
        }
        const tab = await ide.openFile(path, { focus: true });
        if (!tab?.view) { skipped++; continue; }
        if (now) to.push(now);
        const at = Math.min(spot.pos, tab.view.state.doc.length);
        tab.view.dispatch({ selection: { anchor: at }, effects: EditorView.scrollIntoView(at, { y: 'center' }) });
        if (skipped) status(`열 수 없는 곳 ${skipped}개를 건너뛰었습니다.`);
        return;
      }
      const end = step < 0 ? '더 뒤로 갈 곳이 없습니다.' : '더 앞으로 갈 곳이 없습니다.';
      status(skipped ? `열 수 없는 곳 ${skipped}개를 건너뛰었고 ${end}` : end);
    } finally {
      traveling = false;
    }
  }

  /** 위치로 간다(오간 자리를 남긴다). 프로젝트·라이브러리 밖이면 열지 않는다. */
  async function jump(loc, { record: keep = true } = {}) {
    const stamp = await stampOf(loc.path);
    if (stamp == null) { status(`열 수 없는 곳입니다(프로젝트와 라이브러리 소스 밖이거나 없는 파일): ${loc.path}`); return null; }
    if (keep) record();
    // 서버가 디스크의 글로 센 위치(분석 중인 탭이 아님)가 0번 줄이면: BOM이 있는 파일은 한 칸 당긴다(서버는 BOM도 한 글자로 센다).
    let range = loc.range;
    const known = ide.tabFor(loc.path);
    if (range?.start?.line === 0 && !(known?.view && ide.lsp()?.isOpen(known.uri))) {
      const tab = await ide.openFile(loc.path, { focus: true });
      if (tab?.encoding === BOM_ENCODING) range = withoutBom({ range }).range;
    }
    return ide.openFile(loc.path, { focus: true, at: range });
  }

  // ── 정의·타입 정의·구현으로 가기 ──

  async function goTo(view, kind = 'definition', pos = view.state.selection.main.head) {
    const lsp = ide.lsp();
    const tab = ide.tabOf(view);
    const spec = GOTO[kind];
    if (!lsp || !tab) { status('분석 서버가 준비되지 않았습니다.'); return; }
    if (!caps()[spec.cap]) { status(`분석 서버가 ${spec.name} 위치로 이동하는 기능을 지원하지 않습니다.`); return; }
    if (!lsp.isOpen(tab.uri)) { status('이 파일은 분석하지 않습니다.'); return; }
    let result;
    try {
      result = await lsp.requestFor(tab.uri, spec.method, { textDocument: { uri: tab.uri }, position: toPosition(view.state.doc, pos) }, { timeout: 15000 });
    } catch (err) {
      if (!(err instanceof StaleError) && err?.code !== CODES.RequestCancelled) status(`${spec.name} 위치를 찾지 못했습니다: ${err?.message || err}`);
      return;
    }
    const found = locationsOf(result, toPath);
    if (!found.length) { status(ide.analyzing() ? `아직 분석하는 중이라 ${spec.name} 위치를 찾지 못했습니다. 끝난 뒤에 다시 시도하세요.` : `${spec.name} 위치를 찾지 못했습니다.`); return; }
    if (found.length === 1) { await jump(found[0]); return; }
    // 여럿이면 고른다(트레이트의 구현 등).
    const word = view.state.wordAt(pos);
    const name = word ? view.state.sliceDoc(word.from, word.to) : '';
    pick(ide.pickHost(), {
      title: `${spec.name} ${found.length}곳${name ? ` — ${name}` : ''}`,
      placeholder: '파일 이름으로 필터',
      source: (query) => found.filter((loc) => !query || matchRank(query, ide.nameOf(loc.path)) >= 0 || ide.relative(loc.path).toLowerCase().includes(query.toLowerCase())),
      row: (loc) => ({ icon: '→', title: `${ide.nameOf(loc.path)}:${(loc.range.start.line ?? 0) + 1}`, note: ide.relative(ide.dirOf(loc.path)) }),
      choose: (loc) => jump(loc),
    });
  }

  // ── 사용처 찾기 ──

  async function references(view, pos = view.state.selection.main.head) {
    const lsp = ide.lsp();
    const tab = ide.tabOf(view);
    if (!lsp || !tab || !lsp.isOpen(tab.uri)) { status('분석 서버가 준비되지 않았습니다.'); return; }
    if (!caps().referencesProvider) { status('분석 서버가 사용처 찾기를 지원하지 않습니다.'); return; }
    const word = view.state.wordAt(pos);
    const name = word ? view.state.sliceDoc(word.from, word.to) : '';
    // 이번 찾기의 결과. 기다리는 사이에 다른 찾기를 시작했으면(refs가 바뀜) 이것은 버린다.
    const mine = refs = { title: `사용처: ${name || '(이름 없음)'}`, hits: [], note: '찾는 중…' };
    refsController?.abort();
    const controller = refsController = new AbortController();
    ide.showPane('search');
    let result;
    try {
      result = await lsp.requestFor(tab.uri, 'textDocument/references', {
        textDocument: { uri: tab.uri }, position: toPosition(view.state.doc, pos), context: { includeDeclaration: true },
      }, { timeout: ide.referencesTimeout || 30000, signal: controller.signal });
    } catch (err) {
      if (refs !== mine) return;
      mine.note = err instanceof StaleError ? '찾는 사이에 문서가 바뀌었습니다. 다시 찾아 주세요.' : `찾지 못했습니다: ${err?.message || err}`;
      ide.renderPane();
      return;
    }
    if (refs !== mine) return;
    if (refsController === controller) refsController = null;
    const found = locationsOf(result, toPath).slice(0, MAX_REF_HITS);
    const hits = await withLines(found);
    if (refs !== mine) return;
    mine.note = found.length ? '' : '찾은 곳이 없습니다.';
    mine.hits = hits;
    mine.cut = (Array.isArray(result) ? result.length : 0) > MAX_REF_HITS;
    ide.showPane('search');
  }

  /** 위치들에 그 줄의 글을 붙인다(열린 탭은 편집기의 글, 아니면 파일을 읽는다). */
  async function withLines(found) {
    const byFile = new Map();
    for (const loc of found) {
      const key = ide.lower(loc.path);
      if (!byFile.has(key)) byFile.set(key, { path: loc.path, locs: [] });
      byFile.get(key).locs.push(loc);
    }
    const files = [...byFile.values()].slice(0, MAX_REF_FILES);
    const texts = new Map();
    let next = 0;
    const worker = async () => {
      while (next < files.length) {
        const file = files[next++];
        const tab = ide.tabFor(file.path);
        if (tab?.view) { texts.set(ide.lower(file.path), tab.view.state.doc); continue; }
        try {
          const read = ide.readText ? await ide.readText(file.path) : await ide.invoke('rust_file_read', { root: ide.root(), path: file.path });
          texts.set(ide.lower(file.path), read.text.split('\n'));
          // BOM이 있는 열지 않은 파일: 서버는 BOM을 0번 줄의 한 글자로 센다(앱이 읽은 글에는 없다).
          if (read.encoding === BOM_ENCODING) file.locs = file.locs.map((loc) => ({ ...loc, range: withoutBom({ range: loc.range }).range }));
        } catch { /* 읽지 못한 파일은 줄 글 없이 */ }
      }
    };
    await Promise.all(Array.from({ length: Math.min(6, files.length) }, worker));
    const hits = [];
    for (const file of files) {
      const text = texts.get(ide.lower(file.path));
      for (const loc of file.locs) {
        const line = loc.range.start.line ?? 0;
        let lineText = '';
        if (Array.isArray(text)) lineText = text[line] ?? '';
        else if (text && line < text.lines) lineText = text.line(line + 1).text;
        const col = loc.range.start.character ?? 0;
        const endCol = loc.range.end?.line === line ? loc.range.end.character ?? col : lineText.length;
        hits.push({ path: file.path, line, col, len: Math.max(0, endCol - col), text: lineText.slice(0, 400), range: loc.range });
      }
    }
    hits.sort((a, b) => (ide.within(ide.root(), a.path) ? 0 : 1) - (ide.within(ide.root(), b.path) ? 0 : 1) || a.path.localeCompare(b.path) || a.line - b.line || a.col - b.col);
    return hits;
  }

  /** [찾기 결과] 창을 그린다. */
  function renderRefs(node) {
    const make = ide.make;
    const rows = [];
    if (!refs) {
      rows.push(make('div', 'rust-prob-none', '사용처 찾기(Shift+F12, Alt+F7)의 결과가 여기에 표시됩니다.'));
      node.replaceChildren(...rows);
      return;
    }
    const keys = refs.hits.map((hit) => ide.lower(hit.path));
    const counts = new Map(); // 파일 → 그 파일의 사용처 수(파일마다 전체를 다시 세지 않게 한 번에 센다)
    for (const key of keys) counts.set(key, (counts.get(key) || 0) + 1);
    const head = make('div', 'rust-ref-head');
    head.append(make('b', '', refs.title), make('span', 'rust-dim', refs.hits.length ? `${refs.hits.length}곳 · 파일 ${counts.size}개${refs.cut ? ' (많아서 앞의 것만 표시합니다)' : ''}` : refs.note));
    rows.push(head);
    let last = '';
    for (const [index, hit] of refs.hits.entries()) {
      const key = keys[index];
      if (key !== last) {
        last = key;
        const fileRow = make('div', 'rust-prob-file');
        fileRow.append(ide.fileIcon(hit.path), make('span', 'rust-prob-name', ide.nameOf(hit.path)), make('span', 'rust-dim', ide.relative(ide.dirOf(hit.path))), make('span', 'rust-prob-count', String(counts.get(key))));
        rows.push(fileRow);
      }
      const row = make('div', 'code-hit rust-ref');
      const text = make('span', 'code-hit-text');
      const lead = hit.text.length - hit.text.trimStart().length;
      const from = Math.max(0, hit.col - lead), shown = hit.text.trimStart();
      text.append(shown.slice(0, from), make('b', '', shown.slice(from, from + hit.len)), shown.slice(from + hit.len));
      row.append(make('span', 'code-hit-line', String(hit.line + 1)), text);
      row.tabIndex = -1;
      row.onclick = () => jump({ path: hit.path, range: hit.range });
      rows.push(row);
    }
    node.replaceChildren(...rows);
  }

  // [찾기 결과] 탭은 찾은 적이 있을 때만 보인다.
  ide.addPane('search', { label: () => (refs?.hits.length ? `찾기 결과 ${refs.hits.length}` : '찾기 결과'), render: renderRefs, shown: () => !!refs });

  // ── 이 파일의 구조(Ctrl+F12) ──

  async function outline(view) {
    const lsp = ide.lsp();
    const tab = ide.tabOf(view);
    if (!lsp || !tab || !lsp.isOpen(tab.uri)) { status('분석 서버가 준비되지 않았습니다.'); return; }
    let result;
    try {
      result = await lsp.requestFor(tab.uri, 'textDocument/documentSymbol', { textDocument: { uri: tab.uri } }, { timeout: 10000 });
    } catch (err) {
      if (!(err instanceof StaleError)) status(`구조를 읽지 못했습니다: ${err?.message || err}`);
      return;
    }
    const flat = [];
    const walk = (list, depth, container) => {
      for (const sym of Array.isArray(list) ? list : []) {
        if (!sym || typeof sym.name !== 'string') continue;
        const range = sym.selectionRange || sym.location?.range || sym.range;
        if (!range?.start) continue;
        flat.push({ name: sym.name, kind: sym.kind, depth, range, detail: typeof sym.detail === 'string' ? sym.detail : '', container: container || sym.containerName || '' });
        if (Array.isArray(sym.children)) walk(sym.children, depth + 1, sym.name);
      }
    };
    walk(result, 0, '');
    if (!flat.length) { status('이 파일에서 찾은 심벌이 없습니다.'); return; }
    pick(ide.pickHost(), {
      title: `이 파일의 구조 — ${ide.nameOf(tab.path)}`,
      placeholder: '이름으로 필터',
      source: (query) => (query
        ? flat.map((sym) => [matchRank(query, sym.name), sym]).filter(([rank]) => rank >= 0).sort((a, b) => a[0] - b[0] || a[1].range.start.line - b[1].range.start.line).map(([, sym]) => sym)
        : flat),
      row: (sym) => {
        const [kind, label] = symbolKind(sym.kind);
        return { icon: ICONS[kind] || '·', kind, title: `${'  '.repeat(Math.min(6, sym.depth))}${sym.name}`, note: `${label} · ${sym.range.start.line + 1}`, tip: sym.detail };
      },
      choose: (sym) => {
        const target = ide.tabOf(view);
        if (!target?.view) return;
        record();
        const doc = target.view.state.doc;
        const from = toOffset(doc, sym.range.start), to = toOffset(doc, sym.range.end);
        target.view.dispatch({ selection: { anchor: from, head: to }, effects: EditorView.scrollIntoView(from, { y: 'center' }) });
        target.view.focus();
      },
    });
  }

  // ── 심벌 찾기(Ctrl+T) ──

  function symbols(view) {
    const lsp = ide.lsp();
    if (!lsp) { status('분석 서버가 준비되지 않았습니다.'); return; }
    if (!caps().workspaceSymbolProvider) { status('분석 서버가 심벌 찾기를 지원하지 않습니다.'); return; }
    const word = view ? view.state.wordAt(view.state.selection.main.head) : null;
    pick(ide.pickHost(), {
      title: '심벌 찾기',
      placeholder: ide.texts?.symbolsPlaceholder || '이름 (끝에 #: 함수·타입만, *: 의존 크레이트까지)',
      initial: word ? view.state.sliceDoc(word.from, word.to) : '',
      delay: 200,
      source: async (query, signal) => {
        if (!query) return [];
        const live = ide.lsp();
        if (!live) return [];
        const result = await live.request('workspace/symbol', { query }, { signal, timeout: 15000 });
        return (Array.isArray(result) ? result : []).filter((sym) => sym && typeof sym.name === 'string' && sym.location?.uri).slice(0, 500);
      },
      row: (sym) => {
        const [kind, label] = symbolKind(sym.kind);
        const path = toPath(sym.location.uri) || '';
        const line = sym.location.range?.start?.line;
        const joint = ide.symbolJoint || '::';
        return { icon: ICONS[kind] || '·', kind, title: `${sym.containerName ? `${sym.containerName}${joint}` : ''}${sym.name}`, note: `${label} · ${ide.relative(path)}${line != null ? `:${line + 1}` : ''}` };
      },
      choose: (sym) => {
        const path = toPath(sym.location.uri);
        if (path) jump({ path, range: sym.location.range || { start: { line: 0, character: 0 } } });
      },
    });
  }

  // ── 파일 찾기(Ctrl+P) ──

  function files() {
    const root = ide.root();
    if (!root) return;
    // 목록은 열 때마다 다시 읽는다(Claude가 새 파일을 만들었을 수 있다). 읽는 동안에는 지난번 목록으로 찾는다.
    const loading = ide.invoke('code_files', { root }).then((list) => { fileList = list; return list; }).catch(() => fileList || []);
    pick(ide.pickHost(), {
      title: '파일 찾기',
      placeholder: '파일 이름 (이름:줄 번호)',
      source: async (given) => {
        const list = fileList || await loading;
        const query = given.replace(/:\d*$/, '');
        if (!query) {
          // 적은 것이 없으면 열린 탭(지금 것 빼고)
          return ide.tabs().filter((tab) => tab !== ide.current() && ide.within(root, tab.path)).map((tab) => ide.relative(tab.path).replace(/\\/g, '/'));
        }
        const wantsPath = /[\\/]/.test(query);
        const plain = query.replace(/\\/g, '/');
        // 빈칸으로 나눈 낱말("hello main"): 모두 들어 있으면(차례 상관없이) 찾는다. 글 전체가 맞는 것보다 뒤에, 이름에 모두 든 것이 앞에.
        const words = plain.toLowerCase().split(/\s+/).filter(Boolean);
        const ranked = [];
        for (const file of list) {
          const name = file.slice(file.lastIndexOf('/') + 1);
          let rank = wantsPath ? -1 : matchRank(query, name);
          if (rank < 0) { const whole = matchRank(plain, file); if (whole >= 0) rank = whole + 5; }
          if (rank < 0 && words.length > 1) {
            const lowName = name.toLowerCase(), lowFile = file.toLowerCase();
            if (words.every((word) => lowName.includes(word))) rank = 10;
            else if (words.every((word) => lowFile.includes(word))) rank = 11;
          }
          if (rank >= 0) ranked.push([rank, file]);
        }
        ranked.sort((a, b) => a[0] - b[0] || a[1].length - b[1].length || a[1].localeCompare(b[1]));
        return ranked.slice(0, 400).map(([, file]) => file);
      },
      row: (file) => ({ icon: '', title: file.slice(file.lastIndexOf('/') + 1), note: file.slice(0, Math.max(0, file.lastIndexOf('/'))) }),
      choose: async (file, typed) => {
        const line = Number(/:(\d+)$/.exec(typed || '')?.[1]) || 0;
        record();
        await ide.openFile(ide.join(root, file), { focus: true, at: line ? { line: line - 1, character: 0 } : null });
      },
    });
  }

  // ── 편집기 확장 ──

  const run = (fn) => (view) => { if (view.composing) return false; fn(view); return true; };
  function extensions(tab) {
    return [
      linkField,
      // 이 탭의 글이 바뀌면 뒤로·앞으로 기록의 자리를 옮긴다(기록은 많아야 120개).
      EditorView.updateListener.of((update) => { if (update.docChanged && tab) moved(tab, update); }),
      // 여러 커서는 Alt+클릭으로 더한다(Ctrl+클릭은 정의로 가기).
      EditorView.clickAddsSelectionRange.of((ev) => ev.altKey && !ev.ctrlKey),
      Prec.high(keymap.of([
        { key: 'F12', run: run((view) => goTo(view, 'definition')), preventDefault: true },
        { key: 'Mod-b', run: run((view) => goTo(view, 'definition')), preventDefault: true },
        { key: 'Mod-Alt-b', run: run((view) => goTo(view, 'implementation')), preventDefault: true },
        { key: 'Mod-Shift-F12', run: run((view) => goTo(view, 'typeDefinition')), preventDefault: true },
        { key: 'Shift-F12', run: run((view) => references(view)), preventDefault: true },
        { key: 'Alt-F7', run: run((view) => references(view)), preventDefault: true },
        { key: 'Mod-F12', run: run((view) => outline(view)), preventDefault: true },
        { key: 'Mod-t', run: run((view) => symbols(view)), preventDefault: true },
        { key: 'Mod-p', run: run(() => files()), preventDefault: true },
        { key: 'Alt-ArrowLeft', run: run(() => travel(-1)), preventDefault: true },
        { key: 'Alt-ArrowRight', run: run(() => travel(1)), preventDefault: true },
      ])),
      EditorView.domEventHandlers({
        mousedown(ev, view) {
          if (ev.button !== 0 || !ev.ctrlKey || ev.altKey || ev.shiftKey || ev.metaKey || view.composing) return false;
          const pos = view.posAtCoords({ x: ev.clientX, y: ev.clientY });
          if (pos == null) return false;
          view.dispatch({ effects: setLink.of(null) });
          goTo(view, 'definition', pos);
          return true;
        },
        mousemove(ev, view) {
          const marked = view.state.field(linkField).size > 0;
          if (!ev.ctrlKey || view.composing) {
            if (marked) view.dispatch({ effects: setLink.of(null) });
            return false;
          }
          const pos = view.posAtCoords({ x: ev.clientX, y: ev.clientY });
          const word = pos == null ? null : view.state.wordAt(pos);
          const now = view.state.field(linkField);
          let same = false;
          now.between(0, view.state.doc.length, (from, to) => { same = !!word && from === word.from && to === word.to; });
          if (!same && (word || marked)) view.dispatch({ effects: setLink.of(word ? { from: word.from, to: word.to } : null) });
          return false;
        },
        mouseleave(_ev, view) {
          if (view.state.field(linkField).size) view.dispatch({ effects: setLink.of(null) });
          return false;
        },
        keyup(ev, view) {
          if (ev.key === 'Control' && view.state.field(linkField).size) view.dispatch({ effects: setLink.of(null) });
          return false;
        },
      }),
    ];
  }

  /** 항목 안(편집기 밖: 나무, 아래 창)에서 누른 글쇠. 처리했으면 참. */
  function keydown(ev) {
    if (ev.defaultPrevented || ev.isComposing || ev.keyCode === 229) return false;
    const key = ev.key.toLowerCase();
    const ctrl = ev.ctrlKey && !ev.altKey && !ev.shiftKey;
    const view = ide.current()?.view || null;
    if (ctrl && key === 'p') files();
    else if (ctrl && key === 't') symbols(view);
    else if (ev.altKey && !ev.ctrlKey && !ev.shiftKey && key === 'arrowleft') travel(-1);
    else if (ev.altKey && !ev.ctrlKey && !ev.shiftKey && key === 'arrowright') travel(1);
    else if (view && ev.ctrlKey && !ev.altKey && !ev.shiftKey && key === 'f12') outline(view);
    else return false;
    return true;
  }

  /** 편집기 메뉴에 넣을 것. */
  function menu(view, pos) {
    const word = view.state.wordAt(pos);
    if (!word) return [];
    return [
      { label: '정의로 이동  (F12, Ctrl+클릭)', action: () => goTo(view, 'definition', pos) },
      { label: '타입 정의로 이동  (Ctrl+Shift+F12)', action: () => goTo(view, 'typeDefinition', pos) },
      { label: '구현으로 이동  (Ctrl+Alt+B)', action: () => goTo(view, 'implementation', pos) },
      { label: '사용처 찾기  (Shift+F12, Alt+F7)', action: () => references(view, pos) },
    ];
  }

  return {
    capabilities: NAV_CAPABILITIES,
    extensions,
    keydown,
    menu,
    travel, record, goTo, references, outline, symbols, files,
    /** 파일·폴더의 이름이 바뀌었을 때(rust.js의 retarget에서 부른다): 뒤로·앞으로 기록의 경로를 바꾼다. */
    renamed,
    /** 시험·확인용 */
    debug: () => ({ back: back.length, forward: forward.length, refs: refs ? { title: refs.title, hits: refs.hits.length, note: refs.note } : null }),
  };
}
