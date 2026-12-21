// 프로젝트 항목(Rust·Java)의 편집기(CodeMirror 6) 설정: 언어별 문법 강조, 앱 테마를 따르는 모양, 한국어 문구, 진단 표시, 키.
//
// 묶음(vendor/codemirror/cm.js)은 tools/codemirror/에서 만든다. 색은 모두 CSS 변수(앱 테마와 rust.css의 --c-*)로 적어,
// 앱 테마를 바꾸면 다시 설정하지 않아도 따라간다. 글꼴은 코드 보기 항목과 같은 설정(cypher.code.font)을 쓴다(rust.css의 --rust-font·--rust-size).

import {
  EditorState, EditorView, Compartment, Prec, keymap, lineNumbers, highlightActiveLineGutter, highlightSpecialChars, drawSelection,
  dropCursor, rectangularSelection, crosshairCursor, highlightActiveLine, history, defaultKeymap, historyKeymap, indentWithTab,
  foldGutter, foldKeymap, indentOnInput, bracketMatching, syntaxHighlighting, HighlightStyle, StreamLanguage, indentUnit,
  closeBrackets, closeBracketsKeymap, search, searchKeymap, highlightSelectionMatches, openSearchPanel, gotoLine,
  lintGutter, setDiagnostics, nextDiagnostic, previousDiagnostic, tags as t, rust, json, toml, Transaction,
  java, xml, yaml, properties,
} from './vendor/codemirror/cm.js';
import { toOffset } from './rust-lsp.js';

/** 이보다 긴 파일과 이보다 긴 줄이 있는 파일은 문법 강조·분석 없이 연다(멈추지 않게). */
export const LARGE_TEXT = 2_000_000;
export const LONG_LINE = 20_000;

// ───────────────────────── 언어 ─────────────────────────

/** 작은 Markdown 강조(제목·인용·목록·코드·강조·링크). @codemirror/lang-markdown은 lang-html까지 끌어와 묶음이 커져서 직접 둔다. */
const markdownMode = {
  name: 'markdown',
  startState: () => ({ fence: false }),
  copyState: (state) => ({ ...state }),
  token(stream, state) {
    if (stream.sol()) {
      if (stream.match(/^\s*(```|~~~)/)) { state.fence = !state.fence; stream.skipToEnd(); return 'meta'; }
      if (state.fence) { stream.skipToEnd(); return 'monospace'; }
      if (stream.match(/^#{1,6}(\s.*)?$/)) return 'heading';
      if (stream.match(/^\s*>.*$/)) return 'quote';
      if (stream.match(/^\s*([-*+]|\d+[.)])(?=\s)/)) return 'list';
    }
    if (state.fence) { stream.skipToEnd(); return 'monospace'; }
    if (stream.match(/^`[^`]*`/)) return 'monospace';
    if (stream.match(/^(\*\*|__)(?=\S)(.*?\S)\1/)) return 'strong';
    if (stream.match(/^([*_])(?=\S)([^*_]*?\S)\1/)) return 'emphasis';
    if (stream.match(/^!?\[[^\]]*\]\([^)]*\)/)) return 'link';
    if (stream.match(/^<https?:\/\/[^>]*>/)) return 'url';
    if (stream.match(/^<!--.*?(-->|$)/)) return 'comment';
    stream.next();
    stream.eatWhile(/[^`*_![<]/);
    return null;
  },
};

const LANGS = {
  rust: () => rust(),
  toml: () => StreamLanguage.define(toml),
  markdown: () => StreamLanguage.define(markdownMode),
  json: () => json(),
  java: () => java(),
  xml: () => xml(),
  yaml: () => yaml(),
  properties: () => StreamLanguage.define(properties),
};

/** 파일 이름으로 언어를 정한다(없으면 ''). */
export function langOf(path) {
  const name = String(path).split(/[\\/]/).pop().toLowerCase();
  if (name.endsWith('.rs')) return 'rust';
  if (name.endsWith('.toml') || name === 'cargo.lock') return 'toml';
  if (name.endsWith('.md') || name.endsWith('.markdown')) return 'markdown';
  if (name.endsWith('.json')) return 'json';
  if (name.endsWith('.java')) return 'java';
  if (name.endsWith('.xml') || name.endsWith('.xsd') || name.endsWith('.xsl')) return 'xml';
  if (name.endsWith('.yml') || name.endsWith('.yaml')) return 'yaml';
  if (name.endsWith('.properties')) return 'properties';
  return '';
}

/** 너무 커서 강조·분석 없이 열 글인지. */
export function isLarge(text) {
  if (text.length > LARGE_TEXT) return true;
  let start = 0;
  while (start < text.length) {
    let end = text.indexOf('\n', start);
    if (end < 0) end = text.length;
    if (end - start > LONG_LINE) return true;
    start = end + 1;
  }
  return false;
}

// ───────────────────────── 모양 ─────────────────────────

/** 문법 강조: 코드 보기 항목과 같은 색 변수(--c-*)를 쓴다. */
export const highlightStyle = HighlightStyle.define([
  { tag: [t.keyword, t.controlKeyword, t.moduleKeyword, t.operatorKeyword, t.definitionKeyword, t.modifier, t.self], color: 'var(--c-kw)' },
  { tag: [t.typeName, t.className, t.namespace], color: 'var(--c-ty)' },
  { tag: [t.function(t.definition(t.variableName)), t.definition(t.typeName)], color: 'var(--c-def)' },
  { tag: [t.function(t.variableName), t.function(t.propertyName)], color: 'var(--c-call)' },
  { tag: [t.constant(t.variableName), t.bool, t.null, t.atom], color: 'var(--c-cn)' },
  { tag: [t.number, t.integer, t.float], color: 'var(--c-num)' },
  { tag: [t.string, t.character, t.special(t.string), t.monospace], color: 'var(--c-str)' },
  { tag: t.escape, color: 'var(--c-esc)' },
  { tag: [t.lineComment, t.blockComment, t.comment], color: 'var(--c-com)', fontStyle: 'italic' },
  { tag: t.docComment, color: 'var(--c-doc)', fontStyle: 'italic' },
  { tag: t.macroName, color: 'var(--c-mac)' },
  { tag: t.labelName, color: 'var(--c-mac)', fontStyle: 'italic' },
  { tag: [t.attributeName, t.annotation, t.meta, t.processingInstruction], color: 'var(--c-ann)' },
  { tag: [t.propertyName, t.special(t.variableName)], color: 'var(--c-prop)' },
  { tag: t.heading, color: 'var(--c-def)', fontWeight: 'bold' },
  { tag: t.strong, fontWeight: 'bold' },
  { tag: t.emphasis, fontStyle: 'italic' },
  { tag: [t.link, t.url], color: 'var(--c-attr)', textDecoration: 'underline' },
  { tag: t.quote, color: 'var(--c-com)' },
  { tag: t.list, color: 'var(--c-kw)' },
  { tag: t.invalid, color: 'var(--c-del)' },
]);

/** 편집기 틀의 색: 앱 테마 변수를 쓴다. 바탕 테마(CodeMirror 기본)의 선택 색을 덮으려고 같은 깊이의 선택자를 적는다. */
export const editorTheme = EditorView.theme({
  '&': { height: '100%', color: 'var(--text)', backgroundColor: 'var(--bg)' },
  '.cm-scroller': { fontFamily: 'var(--rust-font, var(--mono-font))', fontSize: 'var(--rust-size, 13px)', lineHeight: '1.46' },
  '.cm-content': { caretColor: 'var(--text)' },
  '.cm-cursor, .cm-dropCursor': { borderLeftColor: 'var(--text)', borderLeftWidth: '2px' },
  '.cm-selectionBackground, &.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-content ::selection': {
    backgroundColor: 'var(--select) !important',
  },
  '.cm-gutters': { backgroundColor: 'var(--bg)', color: 'var(--idle)', border: 'none', borderRight: '1px solid var(--line)' },
  '.cm-activeLine': { backgroundColor: 'color-mix(in srgb, var(--text) 5%, transparent)' },
  '.cm-activeLineGutter': { backgroundColor: 'transparent', color: 'var(--text)' },
  '.cm-selectionMatch': { backgroundColor: 'var(--c-same)' },
  '&.cm-focused .cm-matchingBracket': { backgroundColor: 'var(--c-same)', outline: '1px solid var(--dim)' },
  '&.cm-focused .cm-nonmatchingBracket': { backgroundColor: 'color-mix(in srgb, var(--dead) 30%, transparent)' },
  '.cm-searchMatch': { backgroundColor: 'var(--hit)', color: 'var(--text)' },
  '.cm-searchMatch.cm-searchMatch-selected': { backgroundColor: 'var(--hit-cur)' },
  '.cm-panels': { backgroundColor: 'var(--panel)', color: 'var(--text)' },
  '.cm-panels-top': { borderBottom: '1px solid var(--line)' },
  '.cm-panels-bottom': { borderTop: '1px solid var(--line)' },
  '.cm-panel input, .cm-panel button, .cm-panel label': { fontSize: '12px', fontFamily: 'var(--ui-font)' },
  '.cm-textfield': { backgroundColor: 'var(--field)', color: 'var(--text)', border: '1px solid var(--line)', borderRadius: '3px' },
  '.cm-button': { backgroundImage: 'none', backgroundColor: 'var(--control)', color: 'var(--text)', border: '1px solid var(--line)', borderRadius: '3px' },
  '.cm-tooltip': { backgroundColor: 'var(--panel)', color: 'var(--text)', border: '1px solid var(--line)', fontFamily: 'var(--ui-font)', fontSize: '12px', maxWidth: '640px' },
  '.cm-diagnostic': { whiteSpace: 'pre-wrap', fontFamily: 'var(--rust-font, var(--mono-font))' },
  '.cm-diagnosticSource': { color: 'var(--dim)' },
  '.cm-foldPlaceholder': { backgroundColor: 'var(--chip)', color: 'var(--text)', border: 'none', padding: '0 4px' },
  '.cm-foldGutter .cm-gutterElement': { color: 'var(--idle)', cursor: 'pointer' },
  // 진단 태그: 쓰지 않는 코드는 흐리게(밑줄 대신), 낡은 것은 취소선
  '.cm-lintRange.cm-unnecessary': { backgroundImage: 'none', opacity: '0.55' },
  '.cm-lintRange.cm-deprecated': { textDecoration: 'line-through' },
});

/** CodeMirror가 화면에 쓰는 글(찾기·바꾸기 창, 줄로 이동, 접기, 진단). */
export const phrases = EditorState.phrases.of({
  'Find': '찾기', 'Replace': '바꾸기', 'next': '다음', 'previous': '이전', 'all': '모두', 'match case': '대/소문자',
  'regexp': '정규식', 'by word': '단어 단위', 'replace': '바꾸기', 'replace all': '모두 바꾸기', 'close': '닫기',
  'current match': '현재 찾은 곳', 'replaced $ matches': '$곳을 바꿨습니다', 'replaced match on line $': '$줄에서 바꿨습니다', 'on line': '줄',
  'Go to line': '줄로 이동', 'go': '이동', 'Folded lines': '접은 줄', 'Unfolded lines': '편 줄', 'to': '~', 'folded code': '접은 코드',
  'unfold': '펼치기', 'Fold line': '줄 접기', 'Unfold line': '줄 펼치기', 'Diagnostics': '진단', 'No diagnostics': '진단 없음',
  'Control character': '제어 문자', 'Selection deleted': '선택한 글을 지웠습니다', 'Completions': '자동완성',
});

// ───────────────────────── 편집기 상태 ─────────────────────────

/** 언어(문법 강조)를 담는 칸. 모든 편집기가 같은 칸을 쓴다(칸은 열쇠일 뿐이다): 이름을 바꿔 확장자가 바뀌면 setLanguage로 갈아 끼운다. */
const languageSlot = new Compartment();
const languageOf = (path, large) => {
  const lang = large ? '' : langOf(path);
  return lang && LANGS[lang] ? LANGS[lang]() : [];
};

/** 열린 편집기의 언어를 파일 이름에 맞춰 다시 정한다(이름을 바꿔 확장자가 바뀌었을 때, 다시 읽어 큰 파일이 됐을 때). */
export function setLanguage(view, path, large = false) {
  view.dispatch({ effects: languageSlot.reconfigure(languageOf(path, large)) });
}

/** 읽기 전용 여부를 담는 칸(다시 읽은 파일이 읽지 못한 글자를 품게 되면 읽기 전용으로 바꾼다). */
const readOnlySlot = new Compartment();
/** 열린 편집기를 읽기 전용으로(또는 다시 고칠 수 있게) 바꾼다. */
export function setReadOnly(view, readOnly) {
  if (view.state.readOnly === !!readOnly) return;
  view.dispatch({ effects: readOnlySlot.reconfigure(EditorState.readOnly.of(!!readOnly)) });
}

/** 찾기 창을 열고 바꾸기 칸에 초점을 준다(Ctrl+H). 찾을 글이 비어 있으면(고른 글도 없으면) 찾기 칸에 준다. */
function openReplace(view) {
  openSearchPanel(view);
  requestAnimationFrame(() => {
    const find = view.dom.querySelector('.cm-search input[name=search]');
    const target = find && !find.value ? find : view.dom.querySelector('.cm-search input[name=replace]');
    target?.focus();
    if (target === find) find.select?.();
  });
  return true;
}

/**
 * 탭 하나의 편집기 상태를 만든다.
 *   text, path — 내용과 파일 경로(언어를 정한다)
 *   readOnly — 라이브러리 소스 등
 *   large — 강조 없이(너무 큰 파일)
 *   keys — 더할 키 [{ key, run }](저장 등. 기본 키보다 먼저 듣는다)
 *   onUpdate(update) — 편집기가 바뀔 때(문서 변경 → LSP 동기화, 안 저장 표시)
 *   extra — 더할 확장(2단계: 자동완성·호버 등)
 */
export function createState({ text, path, readOnly = false, large = false, keys = [], onUpdate = () => {}, extra = [] }) {
  return EditorState.create({
    doc: text,
    extensions: [
      phrases,
      lineNumbers(),
      lintGutter(),
      foldGutter(),
      highlightActiveLineGutter(),
      highlightSpecialChars(),
      history(),
      drawSelection(),
      dropCursor(),
      EditorState.allowMultipleSelections.of(true),
      indentOnInput(),
      bracketMatching(),
      closeBrackets(),
      rectangularSelection(),
      crosshairCursor(),
      highlightActiveLine(),
      highlightSelectionMatches(),
      search({ top: true }),
      indentUnit.of('    '),
      EditorState.tabSize.of(4),
      syntaxHighlighting(highlightStyle),
      editorTheme,
      languageSlot.of(languageOf(path, large)),
      readOnlySlot.of(EditorState.readOnly.of(readOnly)),
      Prec.high(keymap.of([
        ...keys,
        { key: 'Mod-g', run: gotoLine, preventDefault: true },
        { key: 'Mod-h', run: openReplace, preventDefault: true },
        { key: 'F8', run: nextDiagnostic, preventDefault: true },
        { key: 'Shift-F8', run: previousDiagnostic, preventDefault: true },
      ])),
      keymap.of([...closeBracketsKeymap, ...defaultKeymap, ...searchKeymap, ...historyKeymap, ...foldKeymap, indentWithTab]),
      EditorView.updateListener.of(onUpdate),
      ...extra,
    ],
  });
}

// ───────────────────────── 진단 ─────────────────────────

const SEVERITY = { 1: 'error', 2: 'warning', 3: 'info', 4: 'hint' };

/** LSP 진단 목록 → CodeMirror 진단(lint) 목록. 위치는 지금 문서 기준으로 맞춘다(문서 밖이면 끝으로). */
export function toLintDiagnostics(doc, items) {
  const out = [];
  for (const item of items) {
    let from = toOffset(doc, item.range?.start), to = toOffset(doc, item.range?.end);
    if (to < from) [from, to] = [to, from];
    const tags = Array.isArray(item.tags) ? item.tags : [];
    const code = typeof item.code === 'string' || typeof item.code === 'number' ? String(item.code) : typeof item.code?.value === 'string' ? item.code.value : '';
    out.push({
      from, to,
      severity: SEVERITY[item.severity] || 'error',
      message: String(item.message ?? ''),
      source: [item.source, code].filter(Boolean).join(' '),
      markClass: [tags.includes(1) && 'cm-unnecessary', tags.includes(2) && 'cm-deprecated'].filter(Boolean).join(' ') || undefined,
    });
  }
  return out;
}

/** 편집기에 진단을 그린다(밑줄·여백 표시·마우스를 올리면 글). */
export function showDiagnostics(view, items) {
  view.dispatch(setDiagnostics(view.state, toLintDiagnostics(view.state.doc, items)));
}

// ───────────────────────── 밖에서 바뀐 내용 넣기 ─────────────────────────

/**
 * 두 글의 다른 부분만 바꾸는 변경(앞뒤의 같은 부분은 그대로 두어 커서·접힌 곳·되돌리기 기록이 덜 흔들린다).
 * 경계는 글자 경계에 맞춘다: 서로게이트 쌍(이모지 등, 😀→😃는 뒤쪽 반만 다르다)을 반으로 가르면 짝 없는 서로게이트가
 * 분석 서버로 가 서버가 죽는다.
 */
export function minimalChange(before, after) {
  const high = (code) => code >= 0xd800 && code <= 0xdbff;
  const low = (code) => code >= 0xdc00 && code <= 0xdfff;
  let start = 0;
  const max = Math.min(before.length, after.length);
  while (start < max && before.charCodeAt(start) === after.charCodeAt(start)) start++;
  // 같은 앞부분이 앞 서로게이트로 끝나면 그 글자부터 바꾼다.
  if (start > 0 && high(before.charCodeAt(start - 1))) start--;
  let endBefore = before.length, endAfter = after.length;
  while (endBefore > start && endAfter > start && before.charCodeAt(endBefore - 1) === after.charCodeAt(endAfter - 1)) { endBefore--; endAfter--; }
  // 같은 뒷부분이 뒤 서로게이트로 시작하면 그 글자까지 바꾼다(앞 반쪽은 바뀌는 쪽에 들어 있다).
  if (endBefore < before.length && low(before.charCodeAt(endBefore)) && endBefore > start) { endBefore++; endAfter++; }
  return { from: start, to: endBefore, insert: after.slice(start, endAfter) };
}

/**
 * 디스크에서 다시 읽은 글을 편집기에 넣는다. 기본은 되돌리기 기록에 넣지 않는다(사용자의 되돌리기가 이 변경을 되돌리지 않고,
 * 기록에 있던 앞의 변경들은 이 변경을 넘어 그대로 되돌릴 수 있다). 고친 것을 버리고 디스크 내용을 읽을 때는 `history`로 기록에 넣어,
 * 되돌리기(Ctrl+Z)로 버린 내용을 다시 찾을 수 있게 한다. 한글 조합 중에는 부르지 않는다(부르는 쪽이 미룬다).
 */
export function replaceText(view, text, { history = false } = {}) {
  const before = view.state.doc.toString();
  if (before === text) return false;
  view.dispatch({
    changes: minimalChange(before, text),
    annotations: [Transaction.addToHistory.of(history), Transaction.remote.of(true)],
  });
  return true;
}
