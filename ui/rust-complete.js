// Rust 프로젝트의 자동완성과 시그니처 도움말.
//
// 자동완성(CodeMirror autocompletion + textDocument/completion):
// - 이름을 치거나 트리거 글자(서버가 알려 준 것: `.`, `::`, `'`, `(`)를 치면 묻는다. Ctrl+Space로 직접 열 수 있다.
// - 서버가 isIncomplete(목록이 덜 찼음)라고 하면 글자를 더 칠 때마다 다시 묻는다(앞의 요청은 $/cancelRequest로 취소).
//   다 찬 목록이면 더 치는 글자로 이쪽에서 거른다.
// - 고르면 textEdit을 넣는다. 스니펫($1, ${1:이름}, $0)은 CodeMirror 스니펫으로 바꿔 Tab으로 칸을 옮긴다.
// - additionalTextEdits(자동 import 등)는 같이 넣는다. 서버가 나중에 알려 주는 것(completionItem/resolve)이면 고른 뒤 물어서 넣는다.
// - 오른쪽 문서 칸은 completionItem/resolve로 받은 문서를 안전하게 그린다(rust-markdown.js).
// - 항목의 command는 아는 것(editor.action.triggerParameterHints → 시그니처 도움말)만 한다.
// 한글: 조합 중에는 완성을 묻지 않는다. 조합을 끝내는 글쇠(Enter·Tab)가 완성 고르기에 또 쓰이지 않게, 조합이 막 끝난 직후(120ms)의
// Enter·Tab·위아래 글쇠는 완성 창을 닫기만 하고 편집기의 원래 동작으로 넘긴다. 조합 중의 글쇠(keyCode 229)는 CodeMirror가 "Process"로 보아 고르지 않는다.
// 조합이 끝나도 글은 그대로라 CodeMirror가 다시 묻지 않으므로, 조합이 끝나고 잠시(60ms) 아무 일이 없으면 한 번 묻는다
// (그사이 다음 글자를 조합하기 시작했거나 Enter·Space·방향 글쇠·누르기가 들어왔으면 묻지 않는다. 주석·문자열 안, 낱말 가운데도 묻지 않는다).
//
// Enter: 목록이 보이는데 서버에 다시 묻는 중이면(글자를 더 쳐서 isIncomplete 목록을 다시 받는 중 — CodeMirror는 이때 목록을 "비활성"으로 두고
// Enter를 받지 않아 줄바꿈이 들어갔다) Enter를 잡아 두었다가 답이 오면 고른다(2초 안. 그사이 글이 바뀌면 버린다, 목록이 없어지면 줄바꿈).
//
// 시그니처 도움말(textDocument/signatureHelp): `(`·`,`·`<`를 치거나 Ctrl+Shift+Space로 연다. 열려 있는 동안 커서가 움직이면
// 잠시 뒤 다시 묻는다(묶어서). Esc로 닫는다.

import {
  EditorView, StateField, StateEffect, ViewPlugin, Prec, keymap, showTooltip, autocompletion, snippet, startCompletion, closeCompletion,
  completionStatus, syntaxTree, indentUnit, pickedCompletion, acceptCompletion, selectedCompletion, insertNewlineAndIndent,
} from './vendor/codemirror/cm.js';
import { toOffset, toPosition, StaleError } from './rust-lsp.js';
import { renderMarkdown, markupText, fromJavadoc, highlightInto } from './rust-markdown.js';
import { editsToChanges, whenNotComposing } from './rust-edit.js';

const MAX_ITEMS = 3000;
const SIGNATURE_DELAY = 120, SIGNATURE_MOVE_DELAY = 250;
/** 조합이 끝난 뒤 완성을 묻기 전에 기다리는 시간(그사이 다음 글자 조합·Enter·Space 등이 들어오는지 본다). */
const AFTER_COMPOSITION_DELAY = 60;
/** 조합을 막 끝낸 직후(이 시간 안)의 이 글쇠들은 완성을 고르거나 옮기지 않는다(입력기가 확정 뒤 한 번 더 보내는 글쇠). */
const COMPOSITION_GUARD = 120;
const GUARDED_KEYS = new Set(['Enter', 'Tab', 'ArrowUp', 'ArrowDown', 'PageUp', 'PageDown']);
/** 다시 묻는 중에 누른 Enter를 잡아 두는 가장 긴 시간과, 답을 확인하는 간격(Enter를 누른 뒤에만 잠깐 돈다). */
const ENTER_HOLD_MS = 2000, ENTER_CHECK_MS = 30;

/**
 * 목록이 보이는데 다시 묻는 중(비활성)일 때 누른 Enter: 답이 오면 고르고, 목록이 없어지면 줄바꿈을 넣는다.
 * 그사이 글이나 커서가 바뀌었으면(더 쳤다) 이 Enter는 버린다. 다룬 것이면 참.
 */
export function holdEnter(view) {
  // 다시 묻는 동안 CodeMirror는 목록을 비활성으로 두어 selectedCompletion이 null이다: 보이는 목록에 고른 줄이 있는지는 화면으로 본다.
  if (view.composing || completionStatus(view.state) !== 'pending' || !view.dom.querySelector('.cm-tooltip-autocomplete li[aria-selected]')) return false;
  const doc = view.state.doc, head = view.state.selection.main.head, started = performance.now();
  const check = () => {
    if (view.destroyed || view.composing || view.state.doc !== doc || view.state.selection.main.head !== head) return;
    const status = completionStatus(view.state);
    const late = performance.now() - started > ENTER_HOLD_MS;
    if (status === 'active' && selectedCompletion(view.state)) {
      // 새 목록이 막 열렸으면 CodeMirror가 잠깐(75ms) 고르기를 받지 않는다: 받을 때까지 다시 본다.
      if (acceptCompletion(view)) return;
      if (!late) { setTimeout(check, ENTER_CHECK_MS); return; }
    }
    if (status === 'pending' && !late) { setTimeout(check, ENTER_CHECK_MS); return; }
    if (status === 'pending') closeCompletion(view);
    insertNewlineAndIndent(view);
  };
  setTimeout(check, ENTER_CHECK_MS);
  return true;
}

export const COMPLETE_CAPABILITIES = {
  textDocument: {
    completion: {
      dynamicRegistration: false,
      contextSupport: true,
      completionItem: {
        snippetSupport: true,
        commitCharactersSupport: false,
        documentationFormat: ['markdown', 'plaintext'],
        deprecatedSupport: true,
        preselectSupport: true,
        tagSupport: { valueSet: [1] },
        insertReplaceSupport: false,
        labelDetailsSupport: true,
        // 문서·자세히·자동 import는 고르거나 문서 칸을 열 때 묻는다.
        resolveSupport: { properties: ['documentation', 'detail', 'additionalTextEdits'] },
      },
      completionItemKind: { valueSet: Array.from({ length: 25 }, (_, i) => i + 1) },
    },
    signatureHelp: {
      dynamicRegistration: false,
      contextSupport: true,
      signatureInformation: {
        documentationFormat: ['markdown', 'plaintext'],
        parameterInformation: { labelOffsetSupport: true },
        activeParameterSupport: true,
      },
    },
  },
  // rust-analyzer가 완성 항목에 붙이는 명령 중 이쪽이 하는 것(함수를 고르면 시그니처 도움말을 연다).
  // rust-analyzer는 이 목록에 rust-analyzer.triggerParameterHints가 있어야 함수 완성에 그 명령을 붙인다.
  experimental: { commands: { commands: ['rust-analyzer.triggerParameterHints', 'editor.action.triggerParameterHints'] } },
};

/** LSP CompletionItemKind → CodeMirror 표식 이름(그림은 CodeMirror 기본). */
const KIND = {
  1: 'text', 2: 'method', 3: 'function', 4: 'function', 5: 'property', 6: 'variable', 7: 'class', 8: 'interface', 9: 'namespace', 10: 'property',
  11: 'constant', 12: 'constant', 13: 'enum', 14: 'keyword', 15: 'text', 16: 'constant', 17: 'text', 18: 'text', 19: 'namespace', 20: 'enum',
  21: 'constant', 22: 'class', 23: 'text', 24: 'keyword', 25: 'type',
};

// ───────────────────────── 스니펫 ─────────────────────────

/**
 * LSP 스니펫 글을 읽는다 → { text(자리 표시를 뺀 글), fields: [{ seq, from, to }], final(0번 자리, 없으면 null) }.
 * $1, ${1}, ${1:기본}, ${1|a,b|}(첫 것), $0, 변수($TM_…: 기본값이나 빈 글), \$ \} \\ 이스케이프. 안쪽 자리(${1:a${2:b}})는 글로만 남긴다.
 */
export function parseSnippet(source) {
  const s = String(source ?? '');
  let text = '';
  const fields = [];
  let final = null;
  let i = 0;
  const readPlain = (stopAtBrace) => {
    let out = '';
    while (i < s.length) {
      const ch = s[i];
      if (ch === '\\' && i + 1 < s.length && /[$}\\,|]/.test(s[i + 1])) { out += s[i + 1]; i += 2; continue; }
      if (stopAtBrace && ch === '}') break;
      if (ch === '$') {
        const inner = readTabstop();
        if (inner != null) { out += inner.text; continue; }
      }
      out += ch;
      i++;
    }
    return out;
  };
  /** s[i]가 '$'일 때: 자리 하나를 읽어 { seq, text }(변수면 seq null). 자리가 아니면 null(i는 그대로). */
  const readTabstop = () => {
    const start = i;
    let m = /^\$(\d+)/.exec(s.slice(i));
    if (m) { i += m[0].length; return { seq: Number(m[1]), text: '' }; }
    m = /^\$\{(\d+)\}/.exec(s.slice(i));
    if (m) { i += m[0].length; return { seq: Number(m[1]), text: '' }; }
    m = /^\$\{(\d+)\|([^|]*)\|\}/.exec(s.slice(i));
    if (m) { i += m[0].length; return { seq: Number(m[1]), text: m[2].split(',')[0].replace(/\\(.)/g, '$1') }; }
    m = /^\$\{(\d+):/.exec(s.slice(i));
    if (m) {
      i += m[0].length;
      const inner = readPlain(true);
      if (s[i] === '}') { i++; return { seq: Number(m[1]), text: inner }; }
      i = start;
      return null;
    }
    m = /^\$([A-Za-z_]\w*)/.exec(s.slice(i));
    if (m) { i += m[0].length; return { seq: null, text: '' }; }
    m = /^\$\{([A-Za-z_]\w*)(?::|\})/.exec(s.slice(i));
    if (m) {
      i += m[0].length;
      if (m[0].endsWith('}')) return { seq: null, text: '' };
      const inner = readPlain(true);
      if (s[i] === '}') i++;
      return { seq: null, text: inner };
    }
    return null;
  };
  while (i < s.length) {
    const ch = s[i];
    if (ch === '\\' && i + 1 < s.length && /[$}\\]/.test(s[i + 1])) { text += s[i + 1]; i += 2; continue; }
    if (ch === '$') {
      const stop = readTabstop();
      if (stop) {
        const from = text.length;
        text += stop.text;
        if (stop.seq === 0) final = { from, to: text.length };
        else if (stop.seq != null) fields.push({ seq: stop.seq, from, to: text.length });
        continue;
      }
    }
    text += ch;
    i++;
  }
  return { text, fields, final };
}

/**
 * 읽은 스니펫 → CodeMirror snippet() 템플릿(자리는 ${n:기본}, 0번은 맨 마지막 칸). 그대로 나타낼 수 없으면 null(글자 그대로 넣는다).
 * CodeMirror는 `${…}`·`#{…}`만 칸으로 읽고, 다 읽은 뒤 글의 `\{`·`\}`를 `{`·`}`로 바꾼다(이때 앞의 칸 위치를 잘못 옮겨 RangeError가 나기도 한다).
 * 그래서 이스케이프는 쓰지 않는다: 보이는 글에 `${`·`#{`(칸으로 읽힘)이나 `\{`·`\}`(\가 사라짐)가 있으면 null.
 * 칸 이름에는 `{`·`}`를 넣을 수 없으므로, 기본 글에 중괄호가 있으면 칸을 첫 중괄호 앞까지로 줄이고 나머지는 보통 글로 둔다(보이는 글은 같다).
 */
export function toTemplate(parsed) {
  if (/[$#]\{|\\[{}]/.test(parsed.text)) return null;
  const marks = [...parsed.fields, ...(parsed.final ? [{ ...parsed.final, seq: 100000 }] : [])].sort((a, b) => a.from - b.from || a.to - b.to);
  let out = '', at = 0;
  for (const mark of marks) {
    if (mark.from < at) continue;
    const body = parsed.text.slice(mark.from, mark.to);
    const cut = body.search(/[{}]/);
    out += `${parsed.text.slice(at, mark.from)}\${${mark.seq}:${cut < 0 ? body : body.slice(0, cut)}}${cut < 0 ? '' : body.slice(cut)}`;
    at = mark.to;
  }
  return out + parsed.text.slice(at);
}

/**
 * 덧붙일 편집(자동 import 등)과 스니펫을 한 트랜잭션으로 만든다(되돌리기 한 번). CodeMirror snippet()을 가짜 편집기에 적용해
 * 그 트랜잭션을 받아 두 변경을 합친다. 템플릿의 칸 위치가 글을 벗어나면 CodeMirror가 RangeError를 낸다(부르는 쪽이 글자 그대로 넣는다).
 */
export function snippetSpec(state, template, extra, from, to, label) {
  let first = null, base = state;
  if (extra.length) {
    first = state.update({ changes: extra });
    base = first.state;
    from = first.changes.mapPos(from, -1);
    to = first.changes.mapPos(to, 1);
  }
  let second = null;
  snippet(template)({ state: base, dispatch: (tr) => { second = tr; } }, { label }, from, to);
  if (!second) return null;
  return {
    changes: first ? first.changes.compose(second.changes) : second.changes,
    selection: second.selection, effects: second.effects, userEvent: 'input.complete', scrollIntoView: true,
    annotations: pickedCompletion.of({ label }),
  };
}

/** 서버의 답 → 완성 항목(이름이 있는 것). 많으면 서버 순서(preselect, sortText)로 정렬한 뒤 앞의 것만 남긴다. */
export function completionItems(result) {
  const items = (Array.isArray(result) ? result : Array.isArray(result?.items) ? result.items : []).filter((item) => item && typeof item.label === 'string');
  if (items.length <= MAX_ITEMS) return items;
  const keyed = items.map((item, index) => ({ item, index, key: String(item.sortText ?? item.label) }));
  keyed.sort((a, b) => (b.item.preselect ? 1 : 0) - (a.item.preselect ? 1 : 0) || (a.key < b.key ? -1 : a.key > b.key ? 1 : a.index - b.index));
  return keyed.slice(0, MAX_ITEMS).map((each) => each.item);
}

/**
 * 이 트랜잭션들로 친 글자(시그니처 도움말을 열 글자인지 볼 것): 글을 넣은 입력·완성이면 그 뒤 커서 바로 앞의 글자.
 * 괄호 자동 닫기는 `(`를 치면 `()`를 한 번에 넣고 커서를 그 사이에 둔다: 넣은 글의 마지막 글자(`)`)가 아니라 커서 앞을 본다.
 */
export function typedChar(transactions) {
  let typed = '';
  for (const tr of transactions) {
    if (!tr.docChanged || (!tr.isUserEvent('input.type') && !tr.isUserEvent('input.complete'))) continue;
    const head = tr.state.selection.main.head;
    typed = head > 0 ? tr.state.sliceDoc(head - 1, head) : '';
  }
  return typed;
}

/** 문자열·주석 안인지(그 안에서는 직접 부를 때만 완성한다). */
function inQuiet(state, pos) {
  let node = syntaxTree(state).resolveInner(pos, -1);
  for (let depth = 0; node && depth < 4; depth++, node = node.parent) {
    // Rust: LineComment·BlockComment·StringLiteral·RawString·Char, Java: CharacterLiteral·TextBlock도.
    if (/Comment|String|RawString|Char$|CharacterLiteral|TextBlock/.test(node.name)) return true;
  }
  return false;
}

/** 조합이 끝난 뒤 완성을 물을 자리인지: 빈 선택, 커서 앞이 이름(숫자로 시작하지 않음), 커서 뒤는 이름 글자가 아님(낱말 끝), 주석·문자열 밖. */
export function wantsCompletionAfterComposition(state) {
  const sel = state.selection.main;
  if (!sel.empty) return false;
  const line = state.doc.lineAt(sel.head);
  const before = line.text.slice(0, sel.head - line.from), after = line.text.slice(sel.head - line.from);
  const word = /[\p{L}\p{N}_]+$/u.exec(before)?.[0];
  if (!word || /^[0-9]/.test(word) || /^[\p{L}\p{N}_]/u.test(after)) return false;
  return !inQuiet(state, sel.head);
}

/** 여러 줄 글의 둘째 줄부터 at이 있는 줄의 들여쓰기를 붙이고, 줄 앞의 탭은 들여쓰기 단위로 바꾼다. */
function reindent(state, at, text) {
  const base = /^[ \t]*/.exec(state.doc.lineAt(at).text)[0];
  const unit = state.facet(indentUnit);
  return text.split('\n').map((line, index) => (index === 0 ? line : base + line.replace(/^\t+/, (tabs) => unit.repeat(tabs.length)))).join('\n');
}

// ───────────────────────── 시그니처 도움말 ─────────────────────────

const setSignature = StateEffect.define();
const signatureField = StateField.define({
  create: () => null,
  update(value, tr) {
    for (const effect of tr.effects) if (effect.is(setSignature)) return effect.value;
    if (value && tr.docChanged) return { ...value, pos: tr.changes.mapPos(value.pos) };
    return value;
  },
  provide: (field) => showTooltip.from(field, (value) => (value ? {
    pos: value.pos, above: true, strictSide: false, arrow: false,
    create: () => ({ dom: signatureDom(value.help, value.lang) }),
  } : null)),
});

function signatureDom(help, lang = 'rust') {
  const dom = document.createElement('div');
  dom.className = 'rust-signature';
  const signatures = Array.isArray(help?.signatures) ? help.signatures : [];
  const index = Math.min(Math.max(0, help?.activeSignature ?? 0), signatures.length - 1);
  const sig = signatures[index];
  if (!sig) return dom;
  const head = document.createElement('div');
  head.className = 'rust-signature-label';
  const label = String(sig.label ?? '');
  const params = Array.isArray(sig.parameters) ? sig.parameters : [];
  const active = sig.activeParameter ?? help.activeParameter ?? 0;
  const param = params[active];
  let range = null;
  if (Array.isArray(param?.label) && param.label.length === 2) range = [Number(param.label[0]), Number(param.label[1])];
  else if (typeof param?.label === 'string') { const at = label.indexOf(param.label); if (at >= 0) range = [at, at + param.label.length]; }
  if (range && range[0] >= 0 && range[1] <= label.length && range[0] <= range[1]) {
    highlightInto(head, label.slice(0, range[0]), lang);
    const b = document.createElement('b');
    b.className = 'rust-signature-param';
    highlightInto(b, label.slice(range[0], range[1]), lang);
    head.append(b);
    highlightInto(head, label.slice(range[1]), lang);
  } else {
    highlightInto(head, label, lang);
  }
  if (signatures.length > 1) {
    const count = document.createElement('span');
    count.className = 'rust-dim rust-signature-count';
    count.textContent = ` (${index + 1}/${signatures.length})`;
    head.append(count);
  }
  dom.append(head);
  const textOf = (given) => (lang === 'java' && typeof given === 'string' ? fromJavadoc(given) : markupText(given)).trim();
  const paramDoc = textOf(param?.documentation);
  if (paramDoc) dom.append(renderMarkdown(paramDoc, { className: 'rust-signature-doc', lang }));
  const doc = textOf(sig.documentation);
  if (doc) dom.append(renderMarkdown(doc.length > 1200 ? `${doc.slice(0, 1200)}…` : doc, { className: 'rust-signature-doc', lang }));
  return dom;
}

// ───────────────────────── 기능 ─────────────────────────

/**
 * 자동완성·시그니처 도움말을 만든다. ide: rust.js가 준 창구.
 */
export function createComplete(ide) {
  const caps = () => ide.lsp()?.serverCapabilities || {};
  const resolved = new WeakMap(); // LSP 항목 → 풀어 받은 항목(약속)
  const settled = new WeakMap();  // LSP 항목 → 풀어 받은 항목(받은 뒤)
  let lastCompositionEnd = 0;

  /** 항목을 풀어 받는다(문서·자동 import). 서버가 지원하지 않거나 실패하면 원래 항목. */
  function resolve(item, timeout = 3000) {
    if (!caps().completionProvider?.resolveProvider || item.data === undefined) return Promise.resolve(item);
    if (!resolved.has(item)) {
      const lsp = ide.lsp();
      const waiting = lsp
        ? lsp.request('completionItem/resolve', item, { timeout }).then((full) => {
          const value = full && typeof full === 'object' ? full : item;
          settled.set(item, value);
          return value;
        }, () => { resolved.delete(item); return item; })
        : Promise.resolve(item);
      resolved.set(item, waiting);
    }
    return resolved.get(item);
  }

  function source(tab) {
    return async (context) => {
      const lsp = ide.lsp();
      const view = context.view;
      if (!lsp || !lsp.isOpen(tab.uri) || tab.readonly || !caps().completionProvider) return null;
      if (view?.composing) return null;
      const { state, pos } = context;
      const line = state.doc.lineAt(pos);
      const before = line.text.slice(0, pos - line.from);
      const word = /[\p{L}\p{N}_]*$/u.exec(before)[0];
      const prev = before.slice(0, before.length - word.length);
      const triggers = caps().completionProvider.triggerCharacters || [];
      // 빈칸 트리거(jdtls는 `new ` 뒤 완성을 위해 빈칸을 밝힌다)는 저절로 묻지 않는다: 빈칸마다 목록이 뜨면 시끄럽다(Ctrl+Space로는 된다).
      const trigger = triggers.find((ch) => ch && ch.trim() && prev.endsWith(ch) && ch !== '(' && (ch !== ':' || prev.endsWith('::')));
      if (!context.explicit) {
        if (!word && !trigger) return null;
        if (!word && trigger === "'") return null;
        if (inQuiet(state, pos)) return null;
        // 숫자만 친 것(1, 0x1f)은 완성하지 않는다.
        if (word && /^\d/.test(word) && !trigger) return null;
      }
      const controller = new AbortController();
      context.addEventListener?.('abort', () => controller.abort(), { onDocChange: true });
      const lspContext = context.explicit || !trigger || word ? { triggerKind: 1 } : { triggerKind: 2, triggerCharacter: trigger };
      let result;
      try {
        result = await lsp.requestFor(tab.uri, 'textDocument/completion', {
          textDocument: { uri: tab.uri }, position: toPosition(state.doc, pos), context: lspContext,
        }, { signal: controller.signal, timeout: 15000 });
      } catch {
        return null;
      }
      if (context.aborted) return null;
      const items = completionItems(result);
      if (!items.length) return null;
      const incomplete = !Array.isArray(result) && !!result?.isIncomplete;
      const request = { doc: state.doc, pos };
      // 바꿀 범위의 앞: 항목의 textEdit 범위(모두 같다고 본다), 없으면 친 이름의 앞.
      const first = items.find((item) => item.textEdit?.range || item.textEdit?.insert);
      const editRange = first ? first.textEdit.range || first.textEdit.insert : null;
      let from = pos - word.length;
      if (editRange && editRange.start.line === line.number - 1) {
        const start = toOffset(state.doc, editRange.start);
        if (start <= pos && start >= line.from) from = start;
      }
      // 서버의 순서(sortText)를 점수 보탬(boost)으로: 같은 정도로 맞는 것끼리는 서버가 앞에 둔 것이 앞에 온다.
      const order = [...new Set(items.map((item) => item.sortText ?? item.label))].sort();
      const rank = new Map(order.map((key, index) => [key, index]));
      const span = Math.max(1, order.length - 1);
      // 점수까지 같으면 이름순인데, 편집기는 `_`를 `!`보다 앞에 두어 assert_eq!가 assert!보다 먼저 온다. 차례를 글자값으로 정해 준다.
      const plainOrder = (a, b) => (a < b ? -1 : a > b ? 1 : 0);
      const turn = new Map([...items].sort((a, b) => plainOrder(a.sortText ?? a.label, b.sortText ?? b.label) || plainOrder(a.label, b.label)).map((item, index) => [item, String(index).padStart(6, '0')]));
      const options = items.map((item) => {
        const label = String(item.label);
        const detail = item.labelDetails?.description || (typeof item.detail === 'string' ? item.detail : '');
        const boost = item.preselect ? 99 : Math.round(98 - (rank.get(item.sortText ?? item.label) / span) * 196);
        // 매크로는 `!`를 뺀 이름으로 견준다: 이름을 다 쳤을 때 같은 이름의 함수(std::fmt::format)에 밀리지 않게.
        const filterText = String(item.filterText ?? label).replace(/^([\p{L}\p{N}_]+)!.*$/su, '$1');
        return {
          label: filterText,
          displayLabel: label !== filterText ? label : undefined,
          sortText: turn.get(item),
          // 이름 뒤의 짧은 설명(예: "(use std::collections::HashMap)")은 따로 흐리게 그린다.
          labelDetail: typeof item.labelDetails?.detail === 'string' ? item.labelDetails.detail.slice(0, 120) : '',
          detail: detail.length > 80 ? `${detail.slice(0, 80)}…` : detail,
          type: KIND[item.kind] || 'text',
          boost,
          deprecated: item.deprecated === true || (Array.isArray(item.tags) && item.tags.includes(1)),
          info: () => info(item),
          apply: (view2, _completion, applyFrom, applyTo) => apply(tab, view2, item, request, applyFrom, applyTo),
          lsp: item,
        };
      });
      // 보이는 이름이 거르는 글로 시작하면 친 글자와 맞는 부분을 그대로 강조한다.
      const getMatch = (completion, matched) => (completion.displayLabel.startsWith(completion.label) ? matched ?? [] : []);
      return { from, options, getMatch, validFor: incomplete ? undefined : /^[\p{L}\p{N}_]*$/u, filter: true };
    };
  }

  /** 문서 칸: 풀어 받은 항목의 자세히(코드)와 문서(Markdown). */
  async function info(item) {
    const full = await resolve(item);
    const detail = typeof full.detail === 'string' ? full.detail : '';
    const doc = markupText(full.documentation).trim();
    if (!detail && !doc) return null;
    const dom = document.createElement('div');
    dom.className = 'rust-complete-info';
    if (detail && detail !== item.labelDetails?.description) {
      const code = document.createElement('pre');
      code.className = 'rust-md-code';
      highlightInto(code, detail.slice(0, 2000), ide.language || 'rust');
      dom.append(code);
    }
    if (doc) dom.append(renderMarkdown(doc, { onLink: (url) => ide.linkOpen(url), lang: ide.language || 'rust' }));
    return dom;
  }

  /** 항목을 넣는다. request: 물을 때의 문서와 커서. applyFrom·applyTo: 지금 문서에서 바꿀 범위(친 이름). */
  function apply(tab, view, item, request, applyFrom, applyTo) {
    // 물은 뒤로 커서 자리에서 더 친 글자 수(그 뒤의 위치는 그만큼 밀렸다)
    const shift = view.state.doc.length - request.doc.length;
    const mapPos = (offset) => (offset <= request.pos ? offset : offset + shift);
    let from = applyFrom, to = applyTo;
    let newText = typeof item.insertText === 'string' ? item.insertText : String(item.label);
    const edit = item.textEdit;
    if (edit) {
      const range = edit.range || edit.insert;
      newText = String(edit.newText ?? '');
      if (range?.start) {
        // LSP는 이 범위가 한 줄이고 물은 자리를 담는다고 정한다. 다음 줄까지 넘는 범위(jdtls: `calc.` 뒤에서 물으면
        // 줄바꿈 다음 줄의 낱말까지 잡는다)는 물은 자리까지로 자른다(그러지 않으면 다음 줄의 글이 지워진다).
        let end = toOffset(request.doc, range.end);
        if (end > request.doc.lineAt(request.pos).to) end = request.pos;
        from = Math.min(applyFrom, mapPos(toOffset(request.doc, range.start)));
        to = Math.max(applyTo, mapPos(end));
      }
    }
    newText = newText.replace(/\r\n?/g, '\n');
    // 문서 칸을 여느라 이미 풀어 받았으면 그 답의 덧붙일 편집을 쓴다.
    const full = settled.get(item);
    const known = !!full;
    const extraNow = Array.isArray((full || item).additionalTextEdits) ? (full || item).additionalTextEdits : [];
    // 자동 import 등: 이 범위 앞(또는 뒤)의 편집. 물을 때의 문서 기준이라 지금 문서로 옮긴다.
    const extraChanges = (edits) => {
      let changes;
      try { changes = editsToChanges(request.doc, edits); } catch { return []; }
      return changes.map((c) => ({ from: mapPos(c.from), to: mapPos(c.to), insert: c.insert })).filter((c) => c.to <= from || c.from >= to);
    };
    const isSnippet = item.insertTextFormat === 2;
    let parsed = isSnippet ? parseSnippet(newText) : { text: newText, fields: [], final: null };
    // 칸 없이 넣는 여러 줄 글은 지금 줄의 들여쓰기를 따르게 한다(칸이 있는 스니펫은 CodeMirror가 맞춘다).
    if (!parsed.fields.length && newText.includes('\n')) {
      const again = reindent(view.state, from, newText);
      parsed = isSnippet ? parseSnippet(again) : { text: again, fields: [], final: null };
    }
    const extra = extraChanges(extraNow);
    // 칸이 있는 스니펫은 CodeMirror 스니펫으로(칸을 Tab으로 옮겨 다님), 덧붙일 편집과 한 트랜잭션으로 넣는다(되돌리기 한 번).
    // 템플릿으로 나타낼 수 없거나 CodeMirror가 받지 못하면(예외) 보이는 글을 그대로 넣고 첫 칸을 고른다.
    let spec = null;
    if (parsed.fields.length) {
      const template = toTemplate(parsed);
      if (template != null) {
        try { spec = snippetSpec(view.state, template, extra, from, to, item.label); } catch { spec = null; }
      }
    }
    if (!spec) {
      const changes = view.state.changes([...extra, { from, to, insert: parsed.text }]);
      const start = changes.mapPos(from, -1);
      const field = [...parsed.fields].sort((a, b) => (a.seq || Infinity) - (b.seq || Infinity))[0];
      const selection = field ? { anchor: start + field.from, head: start + field.to }
        : { anchor: parsed.final ? start + parsed.final.from : changes.mapPos(to, 1) };
      spec = { changes, selection, userEvent: 'input.complete', scrollIntoView: true };
    }
    view.dispatch(spec);
    // 고를 때 덧붙일 편집을 아직 몰랐으면(서버가 resolve로 알려 줌) 물어서 넣는다.
    if (!extraNow.length && !known && caps().completionProvider?.resolveProvider && item.data !== undefined) {
      // 그 뒤의 편집(답을 기다리는 동안, 한글 조합이 끝나기를 기다리는 동안 친 글)을 모아 위치를 옮긴다.
      const tracker = ide.track(tab);
      const before = view.state.doc;
      resolve(item, 3000).then(async (answer) => {
        try {
          const edits = Array.isArray(answer?.additionalTextEdits) ? answer.additionalTextEdits : [];
          if (!edits.length || !tab.view || tab.view !== view) return;
          let changes;
          try { changes = editsToChanges(request.doc, edits).map((c) => ({ from: mapPos(c.from), to: mapPos(c.to), insert: c.insert })); } catch { return; }
          // 넣은 자리(from) 앞의 것만: 그 뒤의 위치는 넣은 글 때문에 믿을 수 없다.
          changes = changes.filter((c) => c.to <= from && c.to <= before.length);
          if (!changes.length) return;
          // 조합 중이면 끝나기를 기다린다(끝나자마자 다음 글자를 조합하면 또 기다린다). 편집기가 없어졌으면 넣지 않는다.
          if (!(await whenNotComposing(view)) || tab.view !== view) return;
          view.dispatch({ changes: changes.map((c) => ({ from: tracker.map(c.from, -1), to: tracker.map(c.to, 1), insert: c.insert })), userEvent: 'input.complete' });
        } finally {
          tracker.stop();
        }
      });
    }
    const command = item.command;
    if (command) setTimeout(() => ide.runCommand(view, command), 0);
  }

  // ── 시그니처 도움말 ──

  function signaturePlugin(tab) {
    return ViewPlugin.fromClass(class {
      constructor(view) { this.view = view; this.timer = 0; this.controller = null; }
      update(update) {
        if (!update.docChanged && !update.selectionSet) return;
        const open = !!update.state.field(signatureField);
        // 트리거 글자를 쳤으면 연다. 열려 있으면 커서가 움직일 때 다시 묻는다(묶어서).
        // 친 글자는 커서 바로 앞으로 본다(`(`를 치면 괄호 자동 닫기가 `()`를 넣는다: 넣은 글의 끝 `)`가 아니다).
        const typed = typedChar(update.transactions);
        const triggers = caps().signatureHelpProvider?.triggerCharacters || [];
        const retriggers = caps().signatureHelpProvider?.retriggerCharacters || [];
        if (typed && triggers.includes(typed)) this.schedule(SIGNATURE_DELAY, { triggerKind: 2, triggerCharacter: typed, isRetrigger: open });
        else if (open) this.schedule(SIGNATURE_MOVE_DELAY, typed && retriggers.includes(typed) ? { triggerKind: 2, triggerCharacter: typed, isRetrigger: true } : { triggerKind: 3, isRetrigger: true });
      }
      schedule(delay, context) {
        clearTimeout(this.timer);
        this.controller?.abort();
        this.timer = setTimeout(() => this.ask(context), delay);
      }
      async ask(context) {
        const view = this.view;
        const lsp = ide.lsp();
        if (!lsp || !caps().signatureHelpProvider || !lsp.isOpen(tab.uri) || !ide.isActive(tab)) return;
        if (view.composing) { this.schedule(SIGNATURE_MOVE_DELAY, context); return; }
        this.controller = new AbortController();
        const pos = view.state.selection.main.head;
        const now = view.state.field(signatureField);
        let help;
        try {
          help = await lsp.requestFor(tab.uri, 'textDocument/signatureHelp', {
            textDocument: { uri: tab.uri }, position: toPosition(view.state.doc, pos),
            context: { ...context, activeSignatureHelp: now?.help || undefined },
          }, { signal: this.controller.signal, timeout: 5000 });
        } catch { return; }
        if (!tab.view || view.composing) return;
        const ok = Array.isArray(help?.signatures) && help.signatures.length > 0;
        if (!ok && !view.state.field(signatureField)) return;
        view.dispatch({ effects: setSignature.of(ok ? { pos: view.state.selection.main.head, help, lang: ide.language || 'rust' } : null) });
      }
      destroy() { clearTimeout(this.timer); this.controller?.abort(); }
    });
  }

  const plugins = new Map();
  /** 시그니처 도움말을 연다(Ctrl+Shift+Space, 완성 항목의 명령). */
  function signatureHelp(view) {
    const tab = ide.tabOf(view);
    const each = tab && view.plugin(plugins.get(tab));
    each?.schedule(0, { triggerKind: 1, isRetrigger: !!view.state.field(signatureField) });
    return !!each;
  }

  function extensions(tab) {
    const sigPlugin = signaturePlugin(tab);
    plugins.set(tab, sigPlugin);
    // 조합이 끝난 뒤 완성을 한 번 묻기(타이머 하나, 주기 없음): compositionend 뒤 한 박자에 그때의 글·커서를 적고,
    // 잠시 뒤 그대로이면(다음 조합·글쇠·누르기가 없었으면) 묻는다.
    let askTimer = 0;
    const cancelAsk = () => { clearTimeout(askTimer); askTimer = 0; };
    const askLater = (view) => {
      cancelAsk();
      askTimer = setTimeout(() => {
        const mark = { doc: view.state.doc, head: view.state.selection.main.head };
        askTimer = setTimeout(() => {
          askTimer = 0;
          if (view.destroyed || view.composing || view.compositionStarted || !view.hasFocus) return;
          if (tab.view !== view || tab.readonly || !ide.isActive(tab) || completionStatus(view.state)) return;
          if (view.state.doc !== mark.doc || view.state.selection.main.head !== mark.head) return;
          if (!ide.lsp()?.isOpen(tab.uri) || !caps().completionProvider) return;
          if (wantsCompletionAfterComposition(view.state)) startCompletion(view);
        }, AFTER_COMPOSITION_DELAY);
      }, 0);
    };
    return [
      autocompletion({
        override: [source(tab)],
        activateOnTyping: true,
        activateOnTypingDelay: 120,
        maxRenderedOptions: 80,
        icons: true,
        closeOnBlur: true,
        optionClass: (completion) => (completion.deprecated ? 'rust-deprecated' : ''),
        addToOptions: [{
          position: 55, // 이름(50) 다음, 자세히(80) 앞
          render: (completion) => {
            if (!completion.labelDetail) return null;
            const span = document.createElement('span');
            span.className = 'rust-complete-labeldetail';
            span.textContent = completion.labelDetail;
            return span;
          },
        }],
        tooltipClass: () => 'rust-complete',
      }),
      signatureField,
      sigPlugin,
      // 조합을 막 끝낸 Enter·Tab·위아래 글쇠: 완성을 고르거나 옮기지 않는다(그 글쇠는 조합을 끝내는 데 이미 쓰였다).
      Prec.highest(EditorView.domEventHandlers({
        compositionstart() { cancelAsk(); return false; },
        compositionend(_ev, view) { lastCompositionEnd = performance.now(); askLater(view); return false; },
        keydown(ev, view) {
          if (ev.isComposing || ev.keyCode === 229) return false;
          cancelAsk();
          if (GUARDED_KEYS.has(ev.key) && performance.now() - lastCompositionEnd < COMPOSITION_GUARD && completionStatus(view.state)) closeCompletion(view);
          return false;
        },
        mousedown() { cancelAsk(); return false; },
        blur() { cancelAsk(); return false; },
      })),
      Prec.high(keymap.of([
        // 다시 묻는 중이라 CodeMirror가 받지 않은 Enter(완성 고르기)를 잡는다(holdEnter).
        { key: 'Enter', run: (view) => holdEnter(view) },
        { key: 'Mod-Shift-Space', run: (view) => (view.composing ? false : signatureHelp(view)), preventDefault: true },
        { key: 'Escape', run: (view) => { if (!view.state.field(signatureField)) return false; view.dispatch({ effects: setSignature.of(null) }); return true; } },
      ])),
    ];
  }

  return {
    capabilities: COMPLETE_CAPABILITIES,
    extensions,
    /** 탭의 완성 소스(CodeMirror autocompletion의 override와 같은 것. 시험에서 직접 부른다). */
    source,
    signatureHelp,
    /** 완성 창을 연다(시험·메뉴용). */
    startCompletion: (view) => startCompletion(view),
    forget(tab) { plugins.delete(tab); },
  };
}
