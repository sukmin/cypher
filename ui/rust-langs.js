// 프로젝트 항목(Rust·Java) 편집기의 언어: 파일 이름 → 언어, 언어 → 문법 강조, 언어 이름(상태줄·코드 블록).
//
// 문법은 세 갈래다. ① Lezer 문법(@codemirror/lang-*) ② 옛 방식 모드(@codemirror/legacy-modes + StreamLanguage)
// ③ 마땅한 것이 없어 여기 둔 작은 모드(Dockerfile, Makefile, 배치 파일, 설정, 무시 목록, .http, 주석 있는 JSON)와 템플릿(JSP 등).
// 언어는 그 파일을 처음 열 때 만들고, 다음부터는 만든 것을 같이 쓴다. DOM 없이 돌아서 Deno로 시험할 수 있다.

import {
  Language, LanguageSupport, StreamLanguage, defineLanguageFacet, languageDataProp, foldService, matchBrackets, indentUnit, indentService,
  EditorState, Prec, NodeProp, NodeType, Parser, Tree, IterMode, parseMixed, styleTags, tags as t,
  rust, toml, json, java, xml, yaml, yamlFrontmatter, javascript, tsxLanguage, jsxLanguage, html, css, sass, less, vue,
  sql, SQLDialect, MySQL, python, go, php, cpp, markdown, markdownLanguage,
  shell, powerShell, groovy, kotlin, scala, csharp, dart, objectiveC, ruby, lua, perl, swift, protobuf, cmake, velocity, jinja2, r,
} from './vendor/codemirror/cm.js';

// ───────────────────────── 작은 모드 ─────────────────────────

/** 옛 방식 모드가 내는 토큰 이름을 바꾼다(모드마다 같은 이름을 다른 뜻으로 쓴다: 예를 들어 Kotlin의 'def'는 함수 이름이다). 값은 이름이나 (stream) => 이름. */
const recolor = (mode, names) => ({
  ...mode,
  token(stream, state) {
    const token = mode.token(stream, state);
    const to = token && Object.hasOwn(names, token) ? names[token] : token;
    return typeof to === 'function' ? to(stream) : to;
  },
});
const DEF = 'variableName.definition.function';
const VAR = 'variableName.special';
/** 셸: legacy-modes의 것은 탭으로 들인 `<<-EOF`의 끝을 알아보지 못해 그 뒤를 모두 문자열로 읽는다. */
const shellMode = {
  ...shell,
  startState: () => ({ ...shell.startState(), dash: '' }),
  copyState: (state) => ({ ...state, tokens: [...state.tokens] }),
  token(stream, state) {
    if (stream.sol() && state.dash && stream.string.replace(/^\t+/, '') === state.dash) {
      state.dash = '';
      state.tokens.shift();
      stream.skipToEnd();
      return 'string.special';
    }
    const rest = stream.string.slice(stream.pos);
    const token = shell.token(stream, state);
    const here = token === 'string.special' && /^<<-\s*(['"]?)([^'"\s]+)\1/.exec(rest);
    if (here) state.dash = here[2];
    return token;
  },
};
/** 뒤에 여는 괄호가 오는 이름은 부르는 함수로 본다. */
const callOr = (after) => (stream) => (after.test(stream.string.slice(stream.pos)) ? 'variableName.function' : 'variableName');

/**
 * 설정 파일: `이름=값`, `[묶음]`, 주석.
 *   comment — 줄 맨 앞의 주석 글자, sections — [묶음]이 있는지, colon — ':'도 이름과 값을 가르는지,
 *   escape — `\`로 다음 줄에 잇고 \n·\uXXXX를 쓰는지(.properties), env — `export `와 $이름이 있는지
 */
const settingsMode = ({ name, comment, sections = false, colon = false, escape = false, env = false }) => ({
  name,
  startState: () => ({ value: false, more: false }),
  copyState: (state) => ({ ...state }),
  blankLine(state) { state.value = false; state.more = false; },
  token(stream, state) {
    if (stream.sol()) {
      state.value = state.more;
      state.more = false;
      stream.eatSpace();
      if (stream.eol()) return null;
      if (!state.value) {
        if (comment.test(stream.peek())) { stream.skipToEnd(); return 'comment'; }
        if (sections && stream.match(/^\[[^\]]*\]?/)) return 'heading';
        if (env && stream.match(/^export(?=\s)/)) return 'keyword';
      }
    }
    if (!state.value) {
      if (stream.eatSpace()) return null;
      if (stream.eat('=') || (colon && stream.eat(':'))) { state.value = true; return 'operator'; }
      if (escape && stream.match(/^\\./)) return 'propertyName';
      stream.next();
      stream.eatWhile(colon ? /[^=:\s\\]/ : /[^=\s]/);
      return 'propertyName';
    }
    if (stream.match(/^[$#]\{[^}\n]*\}/) || (env && stream.match(/^\$\w+/)) || stream.match(/^@[\w.-]+@/)) return VAR;
    if (escape && stream.eat('\\')) {
      if (stream.eol()) state.more = true;
      else if (!stream.match(/^u[\da-fA-F]{4}/)) stream.next();
      return 'escape';
    }
    if (stream.match(/^(true|false|on|off|yes|no|null)(?=\s*$)/i)) return 'atom';
    if (stream.match(/^-?\d+(\.\d+)?(?=\s*$)/)) return 'number';
    stream.next();
    stream.eatWhile(/[^$#@\\\s]/);
    return 'string';
  },
  languageData: { commentTokens: { line: '#' } },
});

/** 무시 목록(.gitignore·.dockerignore 등): 주석, 되살리기(!), 별표. */
const ignoreMode = {
  name: 'ignore',
  token(stream) {
    if (stream.sol()) {
      if (stream.eat('#')) { stream.skipToEnd(); return 'comment'; }
      if (stream.eat('!')) return 'keyword';
    }
    if (stream.match(/^(\*+|\?|\[[^\]]*\])/)) return 'atom';
    stream.next();
    stream.eatWhile(/[^*?[]/);
    return null;
  },
  languageData: { commentTokens: { line: '#' } },
};

/**
 * Dockerfile: 명령, --옵션, 변수, 문자열. RUN·CMD·ENTRYPOINT·HEALTHCHECK의 뒤(이어진 줄과 <<EOF 글 포함)는 셸로 읽는다.
 * (legacy-modes의 dockerfile 모드는 명령과 문자열만 가린다.)
 */
const DOCKER_WORD = /^(from|run|cmd|label|maintainer|expose|env|add|copy|entrypoint|volume|user|workdir|arg|onbuild|stopsignal|healthcheck|shell)(?=\s|$)/i;
const dockerfileMode = {
  name: 'dockerfile',
  startState: () => ({ word: '', more: false, here: '', sh: shellMode.startState() }),
  copyState: (state) => ({ ...state, sh: shellMode.copyState(state.sh) }),
  token(stream, state) {
    if (stream.sol()) {
      if (state.here) {
        if (stream.match(new RegExp(`^\\t*${state.here}\\s*$`))) { state.here = ''; state.word = ''; return 'meta'; }
        if (state.word !== 'run') { stream.skipToEnd(); return 'string'; }
      } else {
        if (stream.match(/^\s*#.*/)) return 'comment';
        if (!state.more) { state.word = ''; state.sh = shellMode.startState(); }
        state.more = false;
      }
    }
    if (stream.eatSpace()) return null;
    if (!state.here) {
      if (!state.word || state.word === 'onbuild' || state.word === 'healthcheck') {
        const word = stream.match(DOCKER_WORD);
        if (word) { state.word = word[1].toLowerCase(); return 'keyword'; }
        if (!state.word) { stream.skipToEnd(); return null; }
      }
      if (stream.match(/^\\\s*$/)) { state.more = true; return 'escape'; }
      const here = stream.match(/^<<-?(["']?)([A-Za-z_]\w*)\1/);
      if (here) { state.here = here[2]; return 'meta'; }
      if (stream.match(/^--[a-z][\w-]*(?==|\s|$)/)) return 'attributeName';
      if (state.word === 'from' && stream.match(/^as(?=\s)/i)) return 'keyword';
      if (state.word === 'healthcheck' && stream.match(/^none(?=\s*$)/i)) return 'atom';
    }
    if (/^(run|cmd|entrypoint)$/.test(state.word)) return shellMode.token(stream, state.sh);
    if (stream.match(/^\$(\{[^}]*\}|\w+)/)) return VAR;
    if (stream.match(/^"(?:[^"\\]|\\.)*"?/) || stream.match(/^'[^']*'?/)) return 'string';
    if (/^(env|arg|label)$/.test(state.word) && stream.match(/^[\w.-]+(?==|\s|$)/)) return 'propertyName';
    if (stream.match(/^\d+(?=\s|\/|$)/)) return 'number';
    if (state.word === 'expose' && stream.match(/^\/(tcp|udp)/i)) return 'atom';
    stream.next();
    stream.eatWhile(/[^\s$"'=\\/]/);
    return null;
  },
  languageData: { commentTokens: { line: '#' }, closeBrackets: { brackets: ['(', '[', '{', "'", '"'] } },
};

/** Makefile: 목표(이름:), 변수, 지시어, 레시피. */
const makefileMode = {
  name: 'makefile',
  startState: () => ({ more: false }),
  copyState: (state) => ({ ...state }),
  blankLine(state) { state.more = false; },
  token(stream, state) {
    if (stream.sol()) {
      const more = state.more; // 앞줄이 \로 이어졌다
      state.more = /\\$/.test(stream.string);
      if (more) { if (stream.eatSpace()) return null; }
      else if (stream.peek() === '\t') { stream.eatSpace(); stream.match(/^[@+-]+/); return 'meta'; }
      else stream.eatSpace();
      // 이어진 줄의 첫 낱말은 지시어·이름·목표로 보지 않고 아래의 보통 규칙으로 읽는다.
      if (!more) {
        if (stream.match(/^(-?include|sinclude|define|endef|ifeq|ifneq|ifdef|ifndef|else|endif|export|unexport|override|vpath|undefine)(?=[\s(]|$)/)) return 'keyword';
        if (stream.match(/^\.[A-Z_]+(?=\s*:)/)) return 'keyword';
        if (stream.match(/^[\w.-]+(?=\s*([:?+!]|::)?=)/)) return 'propertyName';
        if (stream.match(/^[^\s:#=$][^:#=$]*(?=::?(?!=))/)) return DEF;
      }
    }
    if (stream.eatSpace()) return null;
    if (stream.eat('#')) { stream.skipToEnd(); return 'comment'; }
    const call = stream.match(/^\$[({]([a-z][a-z-]*)(?=\s)/);
    if (call) return 'variableName.function';
    if (stream.match(/^\$\$?(\([\w.@<^+?*%/-]+\)|\{[\w.@<^+?*%/-]+\}|[@<^+?*%|]|\w)/)) return VAR;
    if (stream.match(/^"(?:[^"\\$]|\\.)*"?/) || stream.match(/^'[^']*'?/)) return 'string';
    if (stream.match(/^([:?+!]|::)?=/)) return 'operator';
    if (stream.match(/^\\$/)) return 'escape';
    stream.next();
    stream.eatWhile(/[\w./-]/);
    return null;
  },
  languageData: { commentTokens: { line: '#' } },
};

/** Windows 배치(.bat·.cmd): 주석(rem, ::), 이름표, %변수%, 명령. */
const BATCH_WORD = /^(assoc|call|cd|chcp|chdir|choice|cls|copy|date|defined|del|dir|do|echo|else|endlocal|equ|erase|errorlevel|exist|exit|for|ftype|geq|goto|gtr|if|in|leq|lss|md|mkdir|mklink|move|neq|not|path|pause|popd|prompt|pushd|rd|ren|rename|rmdir|set|setlocal|shift|start|taskkill|time|timeout|title|type|ver|verify|vol|where|xcopy|robocopy)(?![\w.\\-])/i;
const batchMode = {
  name: 'batch',
  startState: () => ({ start: true, quote: false }),
  copyState: (state) => ({ ...state }),
  token(stream, state) {
    if (stream.sol()) { state.start = true; state.quote = false; }
    if (!state.quote && stream.eatSpace()) return null;
    if (state.start) {
      if (stream.eat('@')) return 'meta';
      if (stream.match(/^(::|rem(?=\s|$)).*/i)) return 'comment';
      if (stream.match(/^:[^\s:]+/)) return 'labelName';
      state.start = false;
    }
    if (stream.match(/^%%~?\w+|^%~[\w$:]*?\d|^%[\d*]|^%[^%\s"]+%|^![^!\s"]+!/)) return VAR;
    if (stream.eat('"')) { state.quote = !state.quote; if (state.quote) stream.eatWhile(/[^"%!]/); return 'string'; }
    if (state.quote) { stream.next(); stream.eatWhile(/[^"%!]/); return 'string'; }
    if (stream.match(/^\^./)) return 'escape';
    if (stream.match(/^[&|(]+/)) { state.start = true; return 'operator'; }
    if (stream.match(/^[<>)]+|^==/)) return 'operator';
    if (stream.match(/^\/[a-z?]+(?![\w\\/])/i)) return 'attributeName';
    if (stream.match(BATCH_WORD)) return 'keyword';
    if (stream.match(/^\d+(?![\w.])/)) return 'number';
    if (stream.match(/^:[^\s:&|)=]+/)) return 'labelName';
    stream.next();
    stream.eatWhile(/[^\s%!"^&|<>()=/:]/);
    return null;
  },
  languageData: { commentTokens: { line: 'rem ' } },
};

/** nginx 설정: 지시어(문장의 첫 낱말), $변수, 정규식 자리, 문자열, 단위 있는 수. (legacy-modes의 nginx 모드는 주소의 http까지 지시어로 칠한다.) */
const nginxMode = {
  name: 'nginx',
  startState: () => ({ start: true, regex: false, quote: '', depth: 0 }),
  copyState: (state) => ({ ...state }),
  token(stream, state) {
    if (state.quote) {
      if (stream.match(/^\$(\{\w+\}|\w+)/)) return VAR;
      for (let ch; (ch = stream.next());) {
        if (ch === '\\') stream.next();
        else if (ch === state.quote) { state.quote = ''; break; }
        if (stream.peek() === '$') break;
      }
      return 'string';
    }
    if (stream.eatSpace()) return null;
    if (stream.eat('#')) { stream.skipToEnd(); return 'comment'; }
    if (state.regex) { state.regex = false; stream.eatWhile(/[^\s;]/); return 'regexp'; }
    if (stream.match(/^\$(\{\w+\}|\w+)/)) return VAR;
    const ch = stream.next();
    if (ch === ';' || ch === '{' || ch === '}') {
      state.depth = Math.max(0, state.depth + (ch === '{' ? 1 : ch === '}' ? -1 : 0));
      state.start = true;
      return ch === ';' ? null : 'bracket';
    }
    if (ch === '"' || ch === "'") { state.quote = ch; state.start = false; return 'string'; }
    if (state.start) { state.start = false; stream.eatWhile(/[^\s;{}#"']/); return 'keyword'; }
    if (ch === '~' || (ch === '!' && stream.peek() === '~')) { stream.eatWhile(/[~*]/); state.regex = true; return 'operator'; }
    if (/\d/.test(ch) && stream.match(/^\d*(ms|[smhdwMykKgG])?(?=[\s;]|$)/)) return 'number';
    if (ch === 'o' && stream.match(/^(n|ff)(?=\s*;)/)) return 'atom';
    stream.eatWhile(/[^\s;{}$"']/);
    return null;
  },
  indent: (state, after, cx) => (state.quote ? null : Math.max(0, state.depth - (/^\s*\}/.test(after) ? 1 : 0)) * cx.unit),
  languageData: { commentTokens: { line: '#' }, indentOnInput: /^\s*\}$/ },
};

/** 요청 파일(.http·.rest): 요청 줄, 머리글, 본문(JSON 모양), {{변수}}, ### 구분. */
const httpMode = {
  name: 'http',
  startState: () => ({ part: 'request' }),
  copyState: (state) => ({ ...state }),
  blankLine(state) { if (state.part === 'headers') state.part = 'body'; },
  token(stream, state) {
    if (stream.sol()) {
      if (stream.match(/^###.*/)) { state.part = 'request'; return 'heading'; }
      if (state.part !== 'body' && stream.match(/^\s*(#|\/\/).*/)) return 'comment';
      if (state.part === 'request') {
        if (stream.match(/^@[^\s=]+/)) return 'propertyName';
        if (stream.match(/^(GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS|TRACE|CONNECT)(?=\s)/)) { state.part = 'headers'; return 'keyword'; }
        if (stream.match(/^https?:\/\/[^\s{]*/)) { state.part = 'headers'; return 'url'; }
      } else if (state.part === 'headers' && stream.match(/^[\w-]+(?=\s*:)/)) return 'attributeName';
    }
    if (stream.eatSpace()) return null;
    if (stream.match(/^\{\{[^}]*\}\}/)) return VAR;
    if (stream.match(/^HTTP\/[\d.]+/)) return 'meta';
    if (stream.match(/^https?:\/\/[^\s{"]*/)) return 'url';
    if (stream.match(/^"(?:[^"\\]|\\.)*"(?=\s*:)/)) return 'propertyName';
    if (stream.match(/^"(?:[^"\\{]|\\.|\{(?!\{))*"?/)) return 'string';
    if (state.part === 'body') {
      if (stream.match(/^(true|false|null)\b/)) return 'atom';
      if (stream.match(/^-?\d+(\.\d+)?([eE][+-]?\d+)?\b/)) return 'number';
    }
    stream.next();
    stream.eatWhile(/[^\s"{\d]/);
    return null;
  },
  languageData: { commentTokens: { line: '#' } },
};

/** diff·patch: 파일 머리, @@ 구역, 더한 줄·지운 줄. 구역 안의 `--- …`는 지운 줄이다(SQL 주석 등). */
const diffMode = {
  name: 'diff',
  startState: () => ({ hunk: false }),
  copyState: (state) => ({ ...state }),
  token(stream, state) {
    if (stream.match(/^@@+ .*? @@+/)) { state.hunk = true; return 'keyword'; }
    if (!stream.sol()) { stream.skipToEnd(); return 'comment'; }
    if (stream.match(/^(diff|Index:) /)) { state.hunk = false; stream.skipToEnd(); return 'heading'; }
    const ch = stream.peek();
    const head = !state.hunk && stream.match(/^(---|\+\+\+) /);
    stream.skipToEnd();
    if (head) return 'heading';
    if (ch === '+') return 'inserted';
    if (ch === '-') return 'deleted';
    if (ch === '\\') return 'comment';
    return state.hunk ? null : 'meta';
  },
};

/** 주석을 쓸 수 있는 JSON(JSONC·JSON5: tsconfig.json, .eslintrc 등). lang-json은 주석을 모른다. */
const jsoncMode = {
  name: 'jsonc',
  startState: () => ({ comment: false, depth: 0 }),
  copyState: (state) => ({ ...state }),
  token(stream, state) {
    if (state.comment) {
      if (stream.skipTo('*/')) { stream.match('*/'); state.comment = false; } else stream.skipToEnd();
      return 'comment';
    }
    if (stream.eatSpace()) return null;
    if (stream.match(/^\/\/.*/)) return 'comment';
    if (stream.match('/*')) { state.comment = true; return 'comment'; }
    if (stream.match(/^("(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|[A-Za-z_$\u00a1-\uffff][\w$\u00a1-\uffff]*)(?=\s*:)/)) return 'propertyName';
    if (stream.match(/^"(?:[^"\\]|\\.)*"?/) || stream.match(/^'(?:[^'\\]|\\.)*'?/)) return 'string';
    if (stream.match(/^(true|false|null|undefined|[+-]?(Infinity|NaN))\b/)) return 'atom';
    if (stream.match(/^[+-]?(0x[\da-f]+|(\d+\.?\d*|\.\d+)(e[+-]?\d+)?)/i)) return 'number';
    const ch = stream.next();
    if (ch === '{' || ch === '[') { state.depth++; return 'bracket'; }
    if (ch === '}' || ch === ']') { state.depth = Math.max(0, state.depth - 1); return 'bracket'; }
    return null;
  },
  indent: (state, after, cx) => (state.comment ? null : Math.max(0, state.depth - (/^\s*[}\]]/.test(after) ? 1 : 0)) * cx.unit),
  languageData: { commentTokens: { line: '//', block: { open: '/*', close: '*/' } }, indentOnInput: /^\s*[}\]]$/ },
};
/** 옛 방식 모드에는 접기가 없다: 줄의 마지막 여는 괄호부터 짝까지 접는다. */
const jsoncFold = foldService.of((state, from, to) => {
  const open = /[{[](?=\s*(\/\/.*)?$)/.exec(state.doc.sliceString(from, to));
  if (!open) return null;
  const match = matchBrackets(state, from + open.index, 1, { maxScanDistance: 100_000 });
  return match?.matched && match.end.from > to ? { from: from + open.index + 1, to: match.end.from } : null;
});

// ───────────────────────── 템플릿(JSP·FreeMarker·Handlebars·EJS·ERB) ─────────────────────────
//
// 글을 표시(<% … %>, ${ … }, {{ … }} 등)와 나머지로 가른 뒤, 나머지만 이어서 HTML로 읽는다(lang-php가 하는 방법과 같다: 겹쳐 읽기).
// 그래서 속성 값 한가운데의 ${…}나 태그 사이의 스크립틀릿이 HTML 강조를 망가뜨리지 않는다. 스크립틀릿은 토막마다 따로 Java로 읽으므로
// `<% if (x) { %> … <% } %>`처럼 괄호가 갈라져도 강조는 되지만, 토막을 넘는 접기·괄호 맞춤은 없다.

const nodeType = (id, name, tag) => NodeType.define({ id, name, props: tag ? [styleTags({ [name]: tag })] : [] });
const T = {
  text: nodeType(1, 'TemplateText'),
  code: nodeType(2, 'TemplateCode'),
  comment: nodeType(3, 'TemplateComment', t.blockComment),
  mark: nodeType(4, 'TemplateMark', t.processingInstruction),
  keyword: nodeType(5, 'TemplateKeyword', t.keyword),
  attr: nodeType(6, 'TemplateAttribute', t.attributeName),
  string: nodeType(7, 'TemplateString', t.string),
  number: nodeType(8, 'TemplateNumber', t.number),
  name: nodeType(9, 'TemplateName', t.special(t.variableName)),
};

/** 표시 안에서 코드가 아닌 것(지시자, {{…}})의 작은 강조. */
const PIECE = /("(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*')|(\d+(?:\.\d+)?)|([#/^]?[\p{L}_@$][\p{L}\p{N}_.\-]*)(\s*=(?!=))?/gu;
const TEMPLATE_WORDS = new Set(['as', 'if', 'else', 'elseif', 'each', 'unless', 'with', 'in', 'using', 'true', 'false', 'null', 'this', 'gt', 'gte', 'lt', 'lte', 'eq', 'ne', 'le', 'ge', 'and', 'or', 'not', 'empty', 'div', 'mod', 'instanceof']);
function pieces(text, at, first, put) {
  for (const m of text.matchAll(PIECE)) {
    const from = at + m.index;
    if (m[1]) put(T.string, from, from + m[1].length);
    else if (m[2]) put(T.number, from, from + m[2].length);
    else {
      const type = m[4] ? T.attr : first || /^[#/^]/.test(m[3]) || TEMPLATE_WORDS.has(m[3]) ? T.keyword : T.name;
      put(type, from, from + m[3].length);
    }
    first = false;
  }
}

// 표시: open(여는 글, 이 자리에서 맞춰 봄)과 close(닫는 글) 또는 whole(통째로 맞춤 — 닫히지 않으면 표시가 아니라 글자로 본다).
// 하는 일: 'comment' 통째로 주석, 'code' 안을 그 언어로, 'word' 첫 낱말이 지시어, 'data' 값.
const EL = /[$#]\{(?:[^{}"'\n]|"[^"\n]{0,1000}"|'[^'\n]{0,1000}'|\{[^{}\n]{0,1000}\}){0,2000}\}/y;
const SCRIPT_MARKS = [
  { open: /<%--/y, close: '--%>', as: 'comment' },
  { open: /<%@/y, close: '%>', as: 'word' },
  { open: /<%#/y, close: '%>', as: 'comment' },
  { open: /<%[!=_-]?/y, close: '%>', as: 'code' },
];
const TEMPLATES = {
  jsp: { find: /<%|[$#]\{/g, escape: true, marks: [...SCRIPT_MARKS.filter((mark) => !mark.open.source.endsWith('#')), { whole: EL, head: 2, tail: 1, as: 'data' }], code: () => java() },
  ejs: { find: /<%/g, marks: SCRIPT_MARKS, code: () => javascript() },
  erb: { find: /<%/g, marks: SCRIPT_MARKS, code: () => support('ruby') },
  freemarker: {
    find: /<\/?[#@]|[$#]\{/g,
    marks: [
      { open: /<#--/y, close: '-->', as: 'comment' },
      { whole: /<\/?[#@](?:[^>"'(\n]|"[^"\n]{0,1000}"|'[^'\n]{0,1000}'|\([^()]{0,1000}\)|\n){0,2000}>/y, head: (text) => /^<\/?[#@]/.exec(text)[0].length, tail: 1, as: 'word' },
      { whole: EL, head: 2, tail: 1, as: 'data' },
    ],
  },
  handlebars: {
    find: /\{\{/g,
    marks: [
      { open: /\{\{~?!--/y, close: '--}}', as: 'comment' },
      { open: /\{\{~?!/y, close: '}}', as: 'comment' },
      { whole: /\{\{\{[^{}]{0,5000}\}\}\}/y, head: 3, tail: 3, as: 'data' },
      { whole: /\{\{[^{}]{0,5000}\}\}/y, head: (text) => /^\{\{~?[>&]?/.exec(text)[0].length, tail: 2, as: 'data' },
    ],
  },
};

/**
 * 고치지 않은 자리에 있던 코드 노드(지금 글의 위치 → 나무). 그대로 다시 쓰면 안에 붙은 나무(Java 등)를 다시 만들지 않는다.
 * 안이 끝까지 읽힌 것만 쓴다: 덜 읽힌 것을 다시 쓰면 다 된 것으로 여겨져 색이 빠진 채 남는다.
 */
function oldCode(fragments) {
  const out = new Map();
  for (const { from, to, offset, tree } of fragments) {
    tree.iterate({
      from: from + offset, to: to + offset, mode: IterMode.IgnoreMounts,
      enter(node) {
        const at = node.from - offset;
        if (node.type !== T.code || at < from || node.to - offset > to) return;
        const code = node.node.tree;
        if (code?.prop(NodeProp.mounted)?.tree.length === code.length) out.set(at, code);
      },
    });
  }
  return out;
}

/** 글을 읽어 평평한 문법 나무를 만든다(자식: 글자·표시·코드 등이 차례로). */
function scanTemplate(spec, top, text, start, fragments) {
  const old = spec.code ? oldCode(fragments) : null;
  const nodes = [], positions = [];
  const put = (type, from, to) => { if (to > from) { nodes.push(new Tree(type, [], [], to - from)); positions.push(from); } };
  const inside = (as, from, to) => {
    if (as === 'code') {
      const same = to > from && old.get(start + from);
      if (same && same.length === to - from) { nodes.push(same); positions.push(from); } else put(T.code, from, to);
    } else pieces(text.slice(from, to), from, as === 'word', put);
  };
  let done = 0; // 여기까지 나무에 넣었다
  spec.find.lastIndex = 0;
  for (let hit; (hit = spec.find.exec(text));) {
    const at = hit.index;
    if (spec.escape && text[at] !== '<' && text[at - 1] === '\\') continue; // JSP의 \${…}는 글자다
    for (const mark of spec.marks) {
      const re = mark.open || mark.whole;
      re.lastIndex = at;
      const m = re.exec(text);
      if (!m) continue;
      let head, tail, end;
      if (mark.whole) {
        end = at + m[0].length;
        head = at + (typeof mark.head === 'function' ? mark.head(m[0]) : mark.head);
        tail = end - mark.tail;
      } else {
        head = at + m[0].length;
        const close = text.indexOf(mark.close, head);
        tail = close < 0 ? text.length : close;
        end = close < 0 ? text.length : close + mark.close.length;
      }
      put(T.text, done, at);
      if (mark.as === 'comment') put(T.comment, at, end);
      else {
        put(T.mark, at, head);
        inside(mark.as, head, tail);
        put(T.mark, tail, end);
      }
      done = spec.find.lastIndex = end;
      break;
    }
  }
  put(T.text, done, text.length);
  return new Tree(top, nodes, positions, text.length).balance();
}

/** 나무를 앞의 length 글자까지로 줄인다(걸친 노드는 뺀다). */
function cutTree(tree, length) {
  const nodes = [], positions = [];
  tree.children.forEach((child, i) => {
    const at = tree.positions[i];
    if (at + child.length <= length) nodes.push(child);
    else if (at < length && child.type?.isAnonymous) nodes.push(cutTree(child, length - at));
    else return;
    positions.push(at);
  });
  const cut = new Tree(tree.type, nodes, positions, length);
  cut.props = tree.props; // 겹쳐 읽은 HTML
  return cut;
}

/** HTML 자리에서도 쓸 주석. `<!-- -->`로 막으면 그 안의 JSTL·지시자가 서버에서 그대로 돌아간다. (EJS·ERB의 주석은 안의 %>에서 끊겨 쓰지 않는다.) */
const TEMPLATE_COMMENT = { jsp: { open: '<%--', close: '--%>' }, freemarker: { open: '<#--', close: '-->' }, handlebars: { open: '{{!--', close: '--}}' } };

/** 템플릿 언어를 만든다: HTML을 바탕으로, 표시 안의 코드는 그 언어로. */
function template(name) {
  const spec = TEMPLATES[name];
  const base = html({ matchClosingTags: false, selfClosingTags: true, nestedLanguages: styleLanguages() });
  const code = spec.code?.();
  const comment = [{ commentTokens: { block: TEMPLATE_COMMENT[name] || { open: '<!--', close: '-->' } } }];
  const data = defineLanguageFacet(comment[0]);
  const top = NodeType.define({ id: 0, name: 'Template', top: true, props: [languageDataProp.add(() => data)] });
  const wrap = parseMixed((node) => {
    if (node.type === top) return { parser: base.language.parser, overlay: (child) => child.type === T.text };
    return code && node.type === T.code ? { parser: (code.language || code).parser } : null;
  });
  const parser = new class extends Parser {
    createParse(input, fragments, ranges) {
      const from = ranges[0].from;
      let end = ranges[ranges.length - 1].to, at = from;
      const parse = {
        stoppedAt: null,
        get parsedPos() { return at; },
        stopAt(pos) { this.stoppedAt = pos; end = Math.min(end, pos); },
        advance() { at = end; return scanTemplate(spec, top, input.read(from, end), from, fragments); },
      };
      const mixed = wrap(parse, input, fragments, ranges);
      // 시간이 다 되어 도중에 멈춘 나무는 멈춘 자리까지로 줄여 준다. 그대로 두면 길이가 글 전체라서 편집기가 다 읽은 줄 알고,
      // 아직 읽지 않은 뒤쪽의 색을 지우고(칠 때마다 깜빡인다) 앞서 읽은 나무도 버린다.
      return {
        get parsedPos() { return mixed.parsedPos; },
        get stoppedAt() { return mixed.stoppedAt; },
        stopAt(pos) { mixed.stopAt(pos); },
        advance() {
          const tree = mixed.advance();
          return tree && mixed.stoppedAt != null && mixed.stoppedAt - from < tree.length ? cutTree(tree, Math.max(0, mixed.stoppedAt - from)) : tree;
        },
      };
    }
  }();
  const comments = Prec.highest(EditorState.languageData.of((state, pos, side) => (base.language.isActiveAt(state, pos, side) ? comment : [])));
  return new LanguageSupport(new Language(data, parser, [], name), [comments, base.support, code?.support || []]);
}

// ───────────────────────── 언어 ─────────────────────────

/** HTML·Vue의 <style lang="scss|sass|less">와 <script lang="tsx|jsx">(lang-html은 CSS·JS·TS만 안다). */
const styleLanguages = () => [
  { tag: 'style', attrs: (attrs) => attrs.lang === 'scss', parser: sass().language.parser },
  { tag: 'style', attrs: (attrs) => attrs.lang === 'sass', parser: sass({ indented: true }).language.parser },
  { tag: 'style', attrs: (attrs) => attrs.lang === 'less', parser: less().language.parser },
  { tag: 'script', attrs: (attrs) => attrs.lang === 'tsx', parser: tsxLanguage.parser },
  { tag: 'script', attrs: (attrs) => attrs.lang === 'jsx', parser: jsxLanguage.parser },
];

/**
 * SQL: 표준과 MySQL의 예약어(둘 다 MySQL.spec.keywords에 들어 있다)에 Oracle 등에서 흔한 예약어·타입·함수를 더한 하나의 방언.
 * lang-sql의 토큰 규칙은 ASCII 이름만 알아서 따옴표 없는 한글 이름(`AS 번호`)이 오류 노드가 되므로, 파서에는 ASCII가 아닌 글자를
 * 같은 길이의 영문자로 바꿔 읽힌다(나무에는 위치만 남으므로 강조는 원래 글에 그대로 맞는다).
 */
function businessSql() {
  const made = sql({ dialect: SQLDialect.define({
    identifierQuotes: '"`',
    plsqlQuotingMechanism: true, // Oracle의 q'[it's]'
    keywords: `${MySQL.spec.keywords} matched merge minus prior nocycle rownum package body synonym materialized returning elsif raise pragma partition comment replace`,
    types: 'array bigint bigserial binary bit blob bool boolean bytea char character clob date datetime datetime2 decimal double enum float int integer interval json jsonb large long longblob longtext mediumblob mediumint mediumtext money national nchar nclob number numeric nvarchar nvarchar2 object precision raw real serial smallint text time timestamp timestamptz tinyint tinytext uniqueidentifier unsigned uuid varbinary varchar varchar2 varying xmltype',
    builtin: 'abs avg ceil ceiling coalesce concat count date_add date_format dateadd datediff decode dense_rank floor getdate greatest ifnull instr isnull lag last_day lead least length listagg lower lpad ltrim max min months_between now nullif nvl nvl2 rank regexp_like round row_number rpad rtrim str_to_date string_agg substr substring sum sysdate systimestamp to_char to_date to_number trim trunc upper',
  }) });
  const { data, parser } = made.language;
  const ascii = (text) => text.replace(/[\u0080-\uffff]/g, 'z');
  const wrapped = new class extends Parser {
    createParse(input, fragments, ranges) {
      return parser.createParse({
        get length() { return input.length; },
        get lineChunks() { return input.lineChunks; },
        chunk: (from) => ascii(input.chunk(from)),
        read: (from, to) => ascii(input.read(from, to)),
      }, fragments, ranges);
    }
  }();
  return new LanguageSupport(new Language(data, wrapped, [], 'sql'), made.support);
}

/** 옛 방식 모드로 언어를 만든다. 모드가 글자를 먹지 않고 되풀이해 돌아오면 한 글자를 넘긴다(그대로 두면 CodeMirror가 예외를 내 파일이 열리지 않는다). */
const stream = (mode) => StreamLanguage.define({
  ...mode,
  token(input, state) {
    for (let i = 0; i < 9; i++) {
      const token = mode.token(input, state);
      if (input.pos > input.start) return token;
    }
    input.next();
    return null;
  },
});
/** TOML: legacy-modes의 것은 문자열 안의 줄 나눔 글자(U+2028·2029)에서 끝없이 돈다. 길이가 같은 빈칸으로 바꿔 읽힌다. */
const tomlMode = {
  ...toml,
  token(input, state) {
    if (input.sol()) input.string = input.string.replace(/[\u2028\u2029]/g, ' ');
    return toml.token(input, state);
  },
};
/** 옛 방식 C 계열 모드: 'def'는 정의한 이름이고, 괄호가 따르는 이름은 함수다. */
const clike = (mode, call = /^\s*\(/) => stream(recolor(mode, { def: DEF, variable: callOr(call) }));

/** 언어 → { 이름(상태줄), 코드 블록 이름, 만드는 함수 }. */
const TABLE = {
  rust: ['Rust', 'rust', () => rust()],
  toml: ['TOML', 'toml', () => stream(tomlMode)],
  // 목록·글머리 이어 쓰기, 주소 붙여넣기 같은 편집 동작은 끈다(강조만 쓴다). 맨 앞의 ---…---는 YAML로 읽는다.
  markdown: ['Markdown', 'markdown', () => yamlFrontmatter({
    content: markdown({
      base: markdownLanguage, codeLanguages: codeBlockLanguage, addKeymap: false, completeHTMLTags: false, pasteURLAsLink: false,
      htmlTagLanguage: html({ matchClosingTags: false, autoCloseTags: false }), // 글 속의 List<String> 뒤에 닫는 태그가 붙지 않게
    }),
  })],
  json: ['JSON', 'json', () => json()],
  jsonc: ['JSON', 'jsonc', () => new LanguageSupport(stream(jsoncMode), jsoncFold)],
  java: ['Java', 'java', () => java()],
  xml: ['XML', 'xml', () => xml()],
  yaml: ['YAML', 'yaml', () => yaml()],
  properties: ['Properties', 'properties', () => stream(settingsMode({ name: 'properties', comment: /[#!]/, colon: true, escape: true }))],
  ini: ['설정 파일', 'ini', () => stream(settingsMode({ name: 'ini', comment: /[#;]/, sections: true }))],
  env: ['환경 변수', 'dotenv', () => stream(settingsMode({ name: 'env', comment: /#/, env: true }))],
  ignore: ['제외 목록', '', () => stream(ignoreMode)],
  javascript: ['JavaScript', 'js', () => javascript({ jsx: true })],
  jsx: ['JSX', 'jsx', () => javascript({ jsx: true })],
  typescript: ['TypeScript', 'ts', () => javascript({ typescript: true })],
  tsx: ['TSX', 'tsx', () => javascript({ typescript: true, jsx: true })],
  html: ['HTML', 'html', () => html({ nestedLanguages: styleLanguages() })],
  xhtml: ['XHTML', 'html', () => html({ selfClosingTags: true })],
  css: ['CSS', 'css', () => css()],
  scss: ['SCSS', 'scss', () => sass()],
  sass: ['Sass', 'sass', () => sass({ indented: true })],
  less: ['Less', 'less', () => less()],
  vue: ['Vue', 'vue', () => vue({ base: html({ nestedLanguages: styleLanguages() }) })],
  svelte: ['Svelte', 'svelte', () => vue({ base: html({ nestedLanguages: styleLanguages() }) })],
  jsp: ['JSP', 'jsp', () => template('jsp')],
  ejs: ['EJS', 'ejs', () => template('ejs')],
  erb: ['ERB', 'erb', () => template('erb')],
  freemarker: ['FreeMarker', 'ftl', () => template('freemarker')],
  handlebars: ['Handlebars', 'handlebars', () => template('handlebars')],
  velocity: ['Velocity', 'velocity', () => stream(velocity)],
  jinja: ['Jinja', 'jinja', () => stream(recolor(jinja2, { variable: VAR }))],
  sql: ['SQL', 'sql', () => businessSql()],
  python: ['Python', 'python', () => python()],
  go: ['Go', 'go', () => go()],
  php: ['PHP', 'php', () => php()],
  c: ['C/C++', 'c', () => cpp()],
  cpp: ['C++', 'cpp', () => cpp()],
  objectivec: ['Objective-C', 'objectivec', () => clike(objectiveC)],
  csharp: ['C#', 'csharp', () => clike(csharp)],
  kotlin: ['Kotlin', 'kotlin', () => clike(kotlin)],
  scala: ['Scala', 'scala', () => clike(scala)],
  dart: ['Dart', 'dart', () => clike(dart)],
  groovy: ['Groovy', 'groovy', () => clike(groovy, /^\s*([({]|["'])/)],
  swift: ['Swift', 'swift', () => clike(swift)],
  ruby: ['Ruby', 'ruby', () => stream(recolor(ruby, { def: DEF, tag: 'className', variable: callOr(/^\s*\(/) }))],
  lua: ['Lua', 'lua', () => clike(lua)],
  perl: ['Perl', 'perl', () => stream(recolor(perl, { def: 'keyword', variable: VAR, 'variable-2': VAR }))],
  r: ['R', 'r', () => stream(r)],
  shell: ['셸', 'sh', () => stream(recolor(shellMode, { def: VAR, quote: VAR }))],
  powershell: ['PowerShell', 'powershell', () => stream(recolor(powerShell, { variable: (s) => (s.current()[0] === '$' ? VAR : 'variableName') }))],
  batch: ['배치 파일', 'bat', () => stream(batchMode)],
  dockerfile: ['Dockerfile', 'dockerfile', () => stream(recolor(dockerfileMode, { def: VAR, quote: VAR }))],
  // 레시피는 탭으로 시작해야 한다: 들여쓰기(Tab 키)도 탭으로 넣는다.
  makefile: ['Makefile', 'makefile', () => new LanguageSupport(stream(makefileMode), Prec.high(indentUnit.of('\t')))],
  cmake: ['CMake', 'cmake', () => stream({ ...recolor(cmake, { def: 'keyword' }), languageData: { commentTokens: { line: '#' } } })],
  nginx: ['nginx', 'nginx', () => stream(nginxMode)],
  protobuf: ['Protobuf', 'protobuf', () => stream({ ...protobuf, languageData: { commentTokens: { line: '//' } } })],
  http: ['HTTP 요청', 'http', () => stream(httpMode)],
  diff: ['Diff', 'diff', () => stream(diffMode)],
};

/** 상태줄에 보일 언어 이름(langOf가 준 것으로 찾는다). */
export const LANG_NAME = Object.fromEntries(Object.entries(TABLE).map(([id, [name]]) => [id, name]));

/** 글을 칠 때마다 전체를 훑는 언어(템플릿)는 이보다 길면 강조하지 않는다(글자마다 0.1초 넘게 막힌다). */
const LARGE_TEMPLATE = 500_000;
export const tooLong = (lang, length) => length > LARGE_TEMPLATE && Object.hasOwn(TEMPLATES, lang);

/** Enter를 칠 때의 들여쓰기를 문법에 맡기는 언어. */
const OWN_INDENT = new Set(['rust', 'toml', 'json', 'java', 'xml', 'yaml', 'properties', 'python', 'makefile']);
/**
 * 나머지 언어의 Enter: 여는 괄호나 여는 태그로 끝난 줄 뒤에서, 또는 닫는 것 앞에서만 문법대로 들이고, 보통은 앞줄의 들여쓰기를 잇는다.
 * (문법의 들여쓰기는 스크립틀릿, PL/SQL 본문, 세미콜론 없는 JS, 다른 칸 수로 들인 파일에서 커서를 엉뚱한 칸에 놓는다.)
 */
const OPENED = /[{([]\s*$|<(?![/!?%]|(?:area|base|br|col|embed|hr|img|input|link|meta|param|source|track|wbr)\b)[^<>]*[^/%<>]>\s*$/i;
const keepIndent = indentService.of((cx, pos) => {
  if (cx.simulatedBreak !== pos) return undefined; // Enter가 아니다(닫는 괄호를 쳤을 때 등)
  const line = cx.state.doc.lineAt(pos);
  if (OPENED.test(line.text.slice(0, pos - line.from)) || /^\s*([})\]]|<\/)/.test(cx.textAfterPos(pos))) return undefined;
  return null;
});

const made = new Map();
/** 언어의 확장(문법 강조·들여쓰기 등). 처음 쓸 때 만들고 다음부터는 같은 것을 준다. 모르는 언어면 null. */
export function support(lang) {
  if (!Object.hasOwn(TABLE, lang)) return null;
  if (!made.has(lang)) {
    const found = TABLE[lang][2]();
    made.set(lang, OWN_INDENT.has(lang) ? found : new LanguageSupport(found.language || found, [found.support || [], keepIndent]));
  }
  return made.get(lang);
}

/** 글이 쓰는 들여쓰기 한 단계: 탭 또는 공백 몇 칸. 알 수 없으면 공백 4칸. */
export function indentOf(text) {
  const steps = { 2: 0, 3: 0, 4: 0, 8: 0 };
  let tabs = 0, spaces = 0, before = 0, lines = 0;
  // 빈 줄과 블록 주석의 이어진 줄( * …)은 보지 않는다.
  for (const [, lead] of text.slice(0, 200_000).matchAll(/^([ \t]*)[^\s*]/gm)) {
    if (++lines > 3000) break;
    if (lead.includes('\t')) { tabs++; continue; }
    if (lead) spaces++;
    if (lead.length - before in steps) steps[lead.length - before]++;
    before = lead.length;
  }
  if (tabs > spaces) return '\t';
  const best = [4, 2, 8, 3].reduce((a, b) => (steps[b] > steps[a] ? b : a));
  return ' '.repeat(best);
}

// ───────────────────────── 파일 이름 → 언어 ─────────────────────────

const list = (entries) => {
  const out = new Map();
  for (const [lang, names] of Object.entries(entries)) for (const name of names.split(' ')) out.set(name, lang);
  return out;
};

/** 확장자(모두 소문자). */
const BY_EXT = list({
  rust: 'rs', toml: 'toml', markdown: 'md markdown mdx mdc', java: 'java jav',
  json: 'json map webmanifest har ipynb geojson avsc jsonl ndjson', jsonc: 'jsonc json5 code-workspace',
  xml: 'xml xsd xsl xslt wsdl svg tld tagx jspx iml plist csproj vbproj fsproj props targets nuspec resx xaml config fxml pom jrxml jmx bpmn dmn rss atom launch classpath project xfdl xadl xjs',
  yaml: 'yml yaml', properties: 'properties factories mf prefs', ini: 'ini cfg conf cnf reg service timer socket desktop editorconfig', env: 'env',
  ignore: 'imports',
  javascript: 'js mjs cjs', jsx: 'jsx', typescript: 'ts mts cts', tsx: 'tsx', html: 'html htm', xhtml: 'xhtml',
  css: 'css', scss: 'scss', sass: 'sass', less: 'less', vue: 'vue', svelte: 'svelte',
  jsp: 'jsp jspf tag tagf', ejs: 'ejs', erb: 'erb', freemarker: 'ftl ftlh ftlx', handlebars: 'mustache hbs handlebars', velocity: 'vm vtl', jinja: 'j2 jinja jinja2',
  sql: 'sql ddl dml hql pls pks pkb plsql prc fnc trg pck spc bdy vw', python: 'py pyi pyw', go: 'go', php: 'php phtml',
  c: 'c h', cpp: 'cc cpp cxx hpp hh hxx ino', objectivec: 'm mm', csharp: 'cs csx', kotlin: 'kt kts', scala: 'scala sc sbt', dart: 'dart',
  groovy: 'gradle groovy gvy gsh jenkinsfile', swift: 'swift', ruby: 'rb rake gemspec podspec', lua: 'lua', perl: 'pl pm', r: 'r',
  shell: 'sh bash zsh ksh bats', powershell: 'ps1 psm1 psd1', batch: 'bat cmd', dockerfile: 'dockerfile containerfile', makefile: 'mk mak makefile',
  cmake: 'cmake', nginx: 'nginx nginxconf', protobuf: 'proto', http: 'http rest', diff: 'diff patch',
});

/** 이름이 통째로 정해진 파일(모두 소문자). 값이 ''면 색 없이 연다. */
const BY_NAME = list({
  toml: 'cargo.lock poetry.lock uv.lock pdm.lock pipfile rust-toolchain', properties: 'lombok.config', xml: 'org.eclipse.wst.common.component', json: 'composer.lock pipfile.lock .swcrc .watchmanconfig',
  jsonc: '.babelrc .eslintrc .prettierrc .stylelintrc .jshintrc .jscsrc .lintstagedrc .markdownlintrc .hintrc devcontainer.json api-extractor.json',
  yaml: '.clang-format .clang-tidy yarn.lock', ini: '.editorconfig .npmrc .gitconfig .gitmodules .pylintrc .flake8 .wslconfig',
  ignore: '.gitattributes .browserslistrc codeowners .nvmrc .node-version',
  shell: 'gradlew mvnw .bashrc .bash_profile .bash_aliases .zshrc .zshenv .zprofile .profile .envrc .kshrc',
  makefile: 'makefile gnumakefile', cmake: 'cmakelists.txt', ruby: 'gemfile rakefile podfile vagrantfile fastfile brewfile',
  groovy: 'jenkinsfile', '': 'maven.config jvm.config',
});

/** 폴더까지 보고 가리는 아파치 설정(같은 이름의 폴더 conf.d를 쓴다). */
const APACHE = /(^|\/)(httpd|apache2?)[^/]*\//;
/** 폴더까지 보고 가리는 nginx 설정: nginx.conf, nginx/…conf, conf.d/…conf, sites-available·sites-enabled 안. */
const NGINX = /(^|\/)(nginx[^/]*\.conf|(nginx|conf\.d)\/([^/]+\/)*[^/]+\.conf|sites-(available|enabled)\/[^/]+)$/;
/** 덧붙은 꼬리: 떼고 다시 본다(.env.example, nginx.conf.template, application.yml.sample). */
const TAIL = /\.(example|sample|template|tmpl|tpl|dist|default|orig|bak|old|local)$/;

/** 파일 이름으로 언어를 정한다(대소문자 가리지 않음, 없으면 ''). */
export function langOf(path) {
  const full = String(path).replace(/\\/g, '/').toLowerCase();
  const name = full.slice(full.lastIndexOf('/') + 1);
  if (BY_NAME.has(name)) return BY_NAME.get(name);
  if (/^\.[\w-]*ignore$/.test(name) || name.endsWith('.dockerignore')) return 'ignore';
  if (/^(dockerfile|containerfile)(\..+|[-_][^.]*)?$/.test(name) && !/\.(md|txt|html?|json|ya?ml|sh|ps1|py|js|ts)$/.test(name)) return 'dockerfile';
  if (/^jenkinsfile([-_.].*)?$/.test(name)) return 'groovy';
  if (/^makefile\.\w+$/.test(name)) return 'makefile';
  if (/^\.env(\.|$)/.test(name)) return 'env';
  if (/^[tj]sconfig([.-].*)?\.json$/.test(name) || /(^|\/)\.vscode\/[^/]+\.json$/.test(full)) return 'jsonc';
  if (NGINX.test(full) && !APACHE.test(full)) return 'nginx';
  if (/(^|\/)\.cargo\/config$/.test(full)) return 'toml';
  const dot = name.lastIndexOf('.');
  const lang = dot < 0 ? '' : BY_EXT.get(name.slice(dot + 1)) || '';
  if (!lang && TAIL.test(name)) return langOf(full.replace(TAIL, ''));
  return lang;
}

/** Claude에 넣는 코드 블록의 언어 이름('js', 'vue', 'dockerfile' …). 모르는 파일은 ''. */
export function fenceOf(path) {
  const lang = langOf(path);
  return lang ? TABLE[lang][1] : '';
}

const BY_FENCE = list({
  rust: 'rust', javascript: 'javascript node', typescript: 'typescript', shell: 'shell console shell-session', yaml: 'yaml', python: 'python python3', ruby: 'ruby',
  csharp: 'csharp c#', cpp: 'c++', kotlin: 'kotlin', powershell: 'powershell pwsh', batch: 'batch dos', env: 'dotenv', objectivec: 'objectivec objective-c', perl: 'perl',
  makefile: 'make', protobuf: 'protobuf', freemarker: 'freemarker', velocity: 'velocity', html: 'thymeleaf',
});
/** Markdown 코드 블록(```이름)의 언어. */
function codeBlockLanguage(info) {
  const word = /^[^\s{,:]*/.exec(String(info).trim())[0].toLowerCase();
  const lang = BY_FENCE.get(word) || BY_EXT.get(word) || (word && Object.hasOwn(TABLE, word) ? word : '');
  // Markdown 안의 Markdown은 읽지 않는다(이 함수는 Markdown을 만드는 동안에도 불릴 수 있다).
  if (!lang || lang === 'markdown') return null;
  const found = support(lang);
  return found.language || found;
}
