// 프로젝트 항목(Rust·Java): 분석 서버가 준 Markdown(호버, 완성 문서, 시그니처 문서)을 안전하게 그린다.
//
// 서버가 준 글은 신뢰할 수 없는 입력이다(라이브러리의 문서 주석이 그대로 온다). 그래서 innerHTML을 쓰지 않고
// DOM API(createElement·textContent·append)로 정해 둔 요소만 만든다. 글 안의 HTML 태그는 글자 그대로 보인다.
// 링크는 http(s)만 누를 수 있고, 누르면 부르는 쪽이 준 onLink(주소)로 넘긴다(앱의 link_open → 기본 브라우저).
//
// 다루는 것: 문단, 제목(#), 코드 블록(```, Rust면 편집기와 같은 색), 가로줄(---), 목록(-, *, 1.), 인용(>), 표(글자 그대로),
//           줄 안의 `코드`, **굵게**, *기울임*, [글](주소), <주소>, [`이름`] 같은 문서 안 링크(이름만 보인다), \ 이스케이프.

import { highlightCode, rustLanguage, javaLanguage } from './vendor/codemirror/cm.js';
import { highlightStyle } from './rust-editor.js';

/** 이보다 긴 글은 자른다(아주 긴 문서가 화면을 멈추지 않게). */
const MAX_TEXT = 60_000;

/** HTML 주석을 뺀다. 한 번만 훑는다(정규식은 닫히지 않은 `<!--`가 많으면 제곱 시간이 든다). 닫히지 않은 것은 그대로 둔다. */
function dropComments(text) {
  let out = '', at = 0;
  for (;;) {
    const open = text.indexOf('<!--', at);
    if (open < 0) break;
    const close = text.indexOf('-->', open + 4);
    if (close < 0) break;
    out += text.slice(at, open);
    at = close + 3;
  }
  return out + text.slice(at);
}
/** 강조 색을 입힐 코드 블록의 최대 길이(넘으면 색 없이). */
const MAX_HIGHLIGHT = 20_000;
/** 한 문서에서 강조 색을 입힐 줄 안 `코드`의 수(하나마다 Rust 파서를 돌린다. 넘으면 색 없이). */
const MAX_INLINE_HIGHLIGHTS = 300;
/** 이보다 긴 줄은 Markdown으로 읽지 않고 글자 그대로 보인다. */
const MAX_LINE = 5000;
/** 이보다 깊게 겹친 강조·링크·인용은 글자 그대로. */
const MAX_DEPTH = 8;
/** 짝(], 닫는 * _)을 찾아볼 거리(글자). 그 안에 없으면 글자 그대로. */
const SCAN_LIMIT = 1000;
/** 한 문서를 그리는 동안 짝을 찾느라 훑을 수 있는 글자 수의 합. 다 쓰면 나머지는 글자 그대로(나쁜 입력에서도 빨리 끝나게). */
const SCAN_BUDGET = 500_000;
/** 한 문서에서 만들 요소(줄·강조·코드·링크)의 대략적인 수. 넘으면 나머지는 글자 그대로(툴팁이 아주 커지지 않게). */
const MAX_NODES = 3000;

const el = (tag, className, text) => {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text != null) node.textContent = text;
  return node;
};

/** 누를 수 있는 주소인지(http·https만). */
export const safeUrl = (url) => /^https?:\/\/[^\s]+$/i.test(String(url || '').trim());

/** 강조할 수 있는 언어(코드 블록의 언어 이름 → 파서). */
const PARSERS = { rust: () => rustLanguage.parser, rs: () => rustLanguage.parser, java: () => javaLanguage.parser };

/** 코드를 강조해 parent에 넣는다(lang: 언어 이름, 기본 rust). 아는 언어가 아니거나 너무 길면 글자 그대로. */
export function highlightInto(parent, code, lang = 'rust') {
  const text = String(code ?? '');
  const parser = PARSERS[String(lang || 'rust').toLowerCase()];
  if (!parser || text.length > MAX_HIGHLIGHT) {
    parent.append(text);
    return parent;
  }
  try {
    const tree = parser().parse(text);
    highlightCode(text, tree, highlightStyle,
      (piece, classes) => parent.append(classes ? el('span', classes, piece) : piece),
      () => parent.append('\n'));
  } catch {
    parent.replaceChildren(text);
  }
  return parent;
}

// ───────────────────────── 줄 안 ─────────────────────────
// 모든 찾기는 길이에 한도가 있고(정규식은 지금 자리에서만 맞춰 보는 sticky, 반복 횟수에 상한), 짝을 찾느라 훑은 글자 수는
// ctx.budget에서 뺀다. 겹친 강조·링크는 MAX_DEPTH까지만 따라 들어간다.

const ESCAPABLE = /[\\`*_{}[\]()#+\-.!<>|~]/;
const TICKS = /`+/y;
const AUTOLINK = /<(https?:\/\/[^\s<>]{1,2000})>/iy;
const IMAGE = /!\[([^[\]]{0,1000})\]\([^()]{0,2000}\)/y;
const LINK_TARGET = /\(\s{0,16}<?([^\s)>]{0,2000})>?(?:\s{1,16}"[^"]{0,500}")?\s{0,16}\)/y;
const LINK_TARGET_MAX = 2600;
const REF = /\[[^\]]{0,1000}\]/y;
const SPACE = /\s/;
const LETTER = /[\p{L}\p{N}]/u;

/** 줄 안의 Markdown을 DOM 조각으로 바꿔 parent에 넣는다. ctx: { onLink, budget, highlights }. onLink가 null이면 링크를 눌러도 아무 일 없음. */
function inline(parent, text, ctx, depth = 0, onLink = ctx.onLink) {
  if (depth > MAX_DEPTH || ctx.budget <= 0 || ctx.nodes >= MAX_NODES) { if (text) parent.append(text); return; }
  let plain = '';
  const flush = () => { if (plain) { parent.append(plain); plain = ''; } };
  const deeper = depth < MAX_DEPTH;
  let i = 0;
  while (i < text.length) {
    if (ctx.budget <= 0 || ctx.nodes >= MAX_NODES) { plain += text.slice(i); break; }
    const ch = text[i];
    // 이스케이프: \* \_ \` \[ 등은 글자 그대로
    if (ch === '\\' && i + 1 < text.length && ESCAPABLE.test(text[i + 1])) { plain += text[i + 1]; i += 2; continue; }
    // `코드`(백틱 개수가 같은 곳까지). 닫히지 않은 백틱 줄은 통째로 글자.
    if (ch === '`') {
      TICKS.lastIndex = i;
      const ticks = TICKS.exec(text)[0];
      const end = text.indexOf(ticks, i + ticks.length);
      if (end < 0) { plain += ticks; i += ticks.length; continue; }
      flush();
      ctx.nodes++;
      const code = text.slice(i + ticks.length, end).replace(/^ (.*) $/, '$1');
      const lang = code.length < 200 && ctx.highlights++ < MAX_INLINE_HIGHLIGHTS ? ctx.lang : 'text';
      parent.append(highlightInto(el('code', 'rust-md-inline'), code, lang));
      i = end + ticks.length;
      continue;
    }
    // <https://…> 자동 링크
    if (ch === '<') {
      AUTOLINK.lastIndex = i;
      const m = AUTOLINK.exec(text);
      if (m) { flush(); ctx.nodes++; parent.append(link(m[1], m[1], onLink)); i += m[0].length; continue; }
    }
    // ![대체 글](주소): 그림은 띄우지 않고 대체 글만
    if (ch === '!' && text[i + 1] === '[') {
      IMAGE.lastIndex = i;
      const m = IMAGE.exec(text);
      if (m) { plain += m[1]; i += m[0].length; continue; }
    }
    // [글](주소) · [글][참조] · [`이름`] (문서 안 링크는 이름만)
    if (ch === '[' && deeper) {
      const close = matchBracket(text, i, ctx);
      if (close > i) {
        const label = text.slice(i + 1, close);
        let target = null;
        if (text[close + 1] === '(') {
          LINK_TARGET.lastIndex = close + 1;
          target = LINK_TARGET.exec(text);
          ctx.budget -= target ? target[0].length : Math.min(LINK_TARGET_MAX, text.length - close);
        }
        flush();
        ctx.nodes++;
        if (target) {
          if (safeUrl(target[1])) {
            const a = link('', target[1], onLink);
            inline(a, label, ctx, depth + 1, null);
            parent.append(a);
          } else {
            inline(parent, label, ctx, depth + 1, onLink);
          }
          i = close + 1 + target[0].length;
          continue;
        }
        REF.lastIndex = close + 1;
        const ref = REF.exec(text);
        inline(parent, label, ctx, depth + 1, onLink);
        i = close + 1 + (ref ? ref[0].length : 0);
        continue;
      }
    }
    // **굵게** · __굵게__
    if ((ch === '*' || ch === '_') && text[i + 1] === ch && deeper) {
      const end = text.indexOf(ch + ch, i + 2);
      if (end > i + 2 && !SPACE.test(text[i + 2]) && (ch === '*' || !/\w/.test(text[i - 1] || ''))) {
        flush();
        ctx.nodes++;
        const b = el('b');
        inline(b, text.slice(i + 2, end), ctx, depth + 1, onLink);
        parent.append(b);
        i = end + 2;
        continue;
      }
    }
    // *기울임* · _기울임_(낱말 사이의 _는 글자다: snake_case)
    if ((ch === '*' || ch === '_') && text[i + 1] && !SPACE.test(text[i + 1]) && deeper) {
      const leftOk = ch === '*' || !LETTER.test(text[i - 1] || '');
      const end = leftOk ? findCloser(text, i, ch, ctx) : -1;
      if (end > i + 1) {
        flush();
        ctx.nodes++;
        const em = el('i');
        inline(em, text.slice(i + 1, end), ctx, depth + 1, onLink);
        parent.append(em);
        i = end + 1;
        continue;
      }
    }
    plain += ch;
    i += 1;
  }
  flush();
}

/** text[at]의 '['에 짝이 맞는 ']'의 자리(SCAN_LIMIT 안에 없으면 -1). 안쪽의 `코드`와 이스케이프는 건너뛴다. */
function matchBracket(text, at, ctx) {
  const stop = Math.min(text.length, at + SCAN_LIMIT);
  let depth = 0, found = -1, j = at;
  for (; j < stop; j++) {
    const ch = text[j];
    if (ch === '\\') { j++; continue; }
    if (ch === '`') { const end = text.indexOf('`', j + 1); if (end < 0 || end >= stop) break; j = end; continue; }
    if (ch === '[') depth++;
    else if (ch === ']' && --depth === 0) { found = j; break; }
  }
  ctx.budget -= j - at + 1;
  return found;
}

/** text[i]의 * 또는 _ 를 닫는 같은 기호의 자리(SCAN_LIMIT 안에 없으면 -1). 안쪽의 `코드`와 이스케이프는 건너뛴다. */
function findCloser(text, i, ch, ctx) {
  const stop = Math.min(text.length, i + 1 + SCAN_LIMIT);
  let found = -1, j = i + 1;
  for (; j < stop; j++) {
    const c = text[j];
    if (c === '\\') { j++; continue; }
    if (c === '`') { const tick = text.indexOf('`', j + 1); if (tick < 0 || tick >= stop) break; j = tick; continue; }
    if (c === ch && !SPACE.test(text[j - 1]) && (ch === '*' || !LETTER.test(text[j + 1] || ''))) { found = j; break; }
  }
  ctx.budget -= j - i;
  return found;
}

function link(text, url, onLink) {
  const a = el('a', 'rust-md-link', text || null);
  a.title = url;
  a.href = '#';
  a.onclick = (ev) => {
    ev.preventDefault();
    ev.stopPropagation();
    if (onLink && safeUrl(url)) onLink(url);
  };
  return a;
}

// ───────────────────────── 블록 ─────────────────────────

/**
 * Markdown 글 → DOM(div.rust-md).
 *   onLink(url) — http(s) 링크를 눌렀을 때(없으면 링크를 글자로만 보인다)
 * 아주 긴 줄, 깊게 겹친 것, 짝을 찾느라 오래 걸리는 것은 글자 그대로 보인다. 그리다 예외가 나면 전체를 글자 그대로.
 */
export function renderMarkdown(source, { onLink = null, className = '', lang = 'rust' } = {}) {
  const root = el('div', `rust-md${className ? ` ${className}` : ''}`);
  let text = String(source ?? '');
  if (text.length > MAX_TEXT * 2) text = text.slice(0, MAX_TEXT * 2);
  text = text.replace(/\r\n?/g, '\n');
  // HTML 주석(<!-- -->)은 보이지 않는 것이다(jdtls의 Javadoc 호버가 넣는다). 코드 블록(```) 밖에서만 뺀다.
  if (text.includes('<!--')) text = text.split(/(^```[^\n]*\n[\s\S]*?^```)/m).map((part, i) => (i % 2 ? part : dropComments(part))).join('');
  let cut = false;
  if (text.length > MAX_TEXT) { text = text.slice(0, MAX_TEXT); cut = true; }
  try {
    blocks(root, text, { onLink, budget: SCAN_BUDGET, highlights: 0, nodes: 0, lang }, 0);
  } catch {
    root.replaceChildren(el('pre', 'rust-md-code', text));
  }
  if (cut) root.append(el('p', 'rust-md-cut', '… (너무 길어 뒷부분을 생략했습니다)'));
  return root;
}

/** 줄 끝의 공백 두 칸이나 \는 줄바꿈. */
const hardBreak = (line) => line.endsWith('  ') || line.endsWith('\\');

/** 제목 줄의 # 뒤 글 → 제목(끝의 닫는 #들은 앞이 빈칸일 때만 뺀다: `C#`은 그대로). */
function headingText(rest) {
  let body = rest.trim();
  let end = body.length;
  while (end > 0 && body[end - 1] === '#') end--;
  if (end === 0 || SPACE.test(body[end - 1])) body = body.slice(0, end).trimEnd();
  return body;
}

/** 글을 블록(문단·제목·코드·목록·인용·표)으로 나눠 root에 넣는다. depth: 인용이 겹친 깊이. */
function blocks(root, text, ctx, depth) {
  const lines = text.split('\n');
  let para = [];
  let list = null; // { node, ordered }
  const endPara = () => {
    if (!para.length) return;
    const p = el('p');
    para.forEach((line, index) => {
      if (index) p.append(hardBreak(para[index - 1]) ? el('br') : ' ');
      inline(p, (line.endsWith('\\') ? line.slice(0, -1) : line).trim(), ctx);
    });
    root.append(p);
    para = [];
  };
  const endList = () => { list = null; };
  for (let n = 0; n < lines.length; n++) {
    // 요소가 너무 많아지면 나머지 줄은 글자 그대로 한 덩이로
    if (ctx.nodes >= MAX_NODES) { endPara(); endList(); root.append(el('pre', 'rust-md-code', lines.slice(n).join('\n'))); break; }
    ctx.nodes++;
    const line = lines[n];
    // 아주 긴 줄은 Markdown으로 읽지 않는다(줄 안 찾기·정규식이 오래 걸리지 않게)
    if (line.length > MAX_LINE) { endPara(); endList(); root.append(el('p', '', line)); continue; }
    // 코드 블록
    const fence = /^\s{0,3}(```+|~~~+)\s*([\w+-]*)/.exec(line);
    if (fence) {
      endPara();
      endList();
      const body = [];
      let m = n + 1;
      while (m < lines.length && !lines[m].trimStart().startsWith(fence[1])) body.push(lines[m++]);
      n = m;
      const lang = fence[2] || ctx.lang;
      const pre = el('pre', 'rust-md-code');
      highlightInto(pre, body.join('\n'), lang);
      root.append(pre);
      continue;
    }
    if (!line.trim()) { endPara(); endList(); continue; }
    // 가로줄
    if (/^\s{0,3}([-*_])(\s*\1){2,}\s*$/.test(line)) { endPara(); endList(); root.append(el('hr')); continue; }
    // 제목
    const heading = /^\s{0,3}(#{1,6})\s/.exec(line);
    if (heading) {
      endPara();
      endList();
      const h = el('div', `rust-md-h rust-md-h${heading[1].length}`);
      inline(h, headingText(line.slice(heading[0].length)), ctx);
      root.append(h);
      continue;
    }
    // 인용(MAX_DEPTH보다 깊게 겹친 것은 글자 그대로)
    if (depth < MAX_DEPTH && /^\s{0,3}>/.test(line)) {
      endPara();
      endList();
      const quote = [];
      let m = n;
      while (m < lines.length && /^\s{0,3}>/.test(lines[m])) quote.push(lines[m++].replace(/^\s{0,3}>\s?/, ''));
      n = m - 1;
      const bq = el('blockquote');
      blocks(bq, quote.join('\n'), ctx, depth + 1);
      root.append(bq);
      continue;
    }
    // 표: 글자 그대로(줄 맞춤 유지)
    if (/^\s*\|.*\|\s*$/.test(line) && /^\s*\|?\s*:?-{2,}/.test(lines[n + 1] || '')) {
      endPara();
      endList();
      const rows = [];
      let m = n;
      while (m < lines.length && /^\s*\|.*\|\s*$/.test(lines[m])) rows.push(lines[m++]);
      n = m - 1;
      root.append(el('pre', 'rust-md-table', rows.join('\n')));
      continue;
    }
    // 목록
    const item = /^(\s*)([-*+]|\d{1,9}[.)])\s+(.*)$/.exec(line);
    // 글머리표 목록은 문단 바로 아래에서도 시작한다. 번호 목록은 빈 줄 뒤나 목록 안에서만(문장 속 "1. "을 목록으로 보지 않게).
    if (item && (para.length === 0 || list || /^[-*+]$/.test(item[2]))) {
      endPara();
      const ordered = /\d/.test(item[2]);
      if (!list || list.ordered !== ordered) {
        list = { node: el(ordered ? 'ol' : 'ul'), ordered };
        root.append(list.node);
      }
      const li = el('li');
      // 이어지는 줄(들여쓴 줄)은 같은 항목
      const parts = [item[3]];
      while (n + 1 < lines.length && /^\s{2,}\S/.test(lines[n + 1]) && !/^\s*([-*+]|\d{1,9}[.)])\s+/.test(lines[n + 1])) parts.push(lines[++n].trim());
      inline(li, parts.join(' '), ctx);
      list.node.append(li);
      continue;
    }
    if (list && /^\s{2,}\S/.test(line)) {
      const last = list.node.lastElementChild;
      if (last) { last.append(' '); inline(last, line.trim(), ctx); continue; }
    }
    endList();
    para.push(line);
  }
  endPara();
}

/**
 * 자바 문서 주석의 HTML → Markdown 글. jdtls는 매개변수 정보의 문서를 바꾸지 않고 그대로 준다(호버는 바꿔 준다).
 * 흔한 태그만 바꾸고 나머지 태그는 지운다. `<` 뒤가 태그 이름이 아니면(`a < b`) 글자로 둔다.
 */
export function fromJavadoc(text) {
  return text.slice(0, MAX_TEXT)
    .replace(/\{@(?:code|literal)\s+([^{}]{1,500})\}/g, (_, code) => `\`${code.replace(/</g, '&lt;').replace(/>/g, '&gt;')}\``)
    .replace(/\{@(?:link|linkplain|value)\s+([^{}\s]{1,300})(?:\s+([^{}]{1,300}))?\}/g, (_, name, label) => `\`${label || name.replace(/^#/, '').replace('#', '.')}\``)
    .replace(/<\/?(?:code|tt)>/gi, '`')
    .replace(/<\/?(?:b|strong)>/gi, '**')
    .replace(/<\/?(?:i|em)>/gi, '*')
    .replace(/<li>\s*/gi, '\n- ')
    .replace(/<br\s*\/?>/gi, '\n')
    .replace(/<\/?(?:p|ul|ol|dl|dt|dd|pre|blockquote|table|tr|div|h[1-6])(?:\s[^<>]{0,300})?\/?>/gi, '\n\n')
    .replace(/<\/?[a-z][a-z0-9]{0,15}(?:\s[^<>]{0,300})?\/?>/gi, '')
    .replace(/&(lt|gt|amp|quot|nbsp|#39);/g, (_, name) => ({ lt: '<', gt: '>', amp: '&', quot: '"', nbsp: ' ', '#39': "'" })[name])
    .replace(/\n{3,}/g, '\n\n').trim();
}

/** LSP의 MarkupContent · MarkedString · MarkedString[] → Markdown 글. */
export function markupText(contents) {
  if (contents == null) return '';
  if (typeof contents === 'string') return contents;
  if (Array.isArray(contents)) return contents.map(markupText).filter(Boolean).join('\n\n---\n\n');
  if (typeof contents === 'object') {
    if (typeof contents.kind === 'string') {
      const value = String(contents.value ?? '');
      // plaintext는 Markdown 기호를 그대로 보이게 코드 블록 대신 이스케이프한다.
      return contents.kind === 'markdown' ? value : value.replace(/([\\`*_[\]<>#])/g, '\\$1');
    }
    // MarkedString: { language, value }
    if (typeof contents.value === 'string') return `\`\`\`${contents.language || ''}\n${contents.value}\n\`\`\``;
  }
  return '';
}
