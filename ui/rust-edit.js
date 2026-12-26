// Rust 프로젝트의 고치기 기능: 여러 파일을 고치는 편집(WorkspaceEdit) 적용, 이름 바꾸기(F2), 코드 액션(Alt+Enter·💡),
// 포맷(Shift+Alt+F, 저장할 때 포맷), 매크로 펼쳐 보기(rust-analyzer/expandMacro).
//
// WorkspaceEdit을 적용하는 규칙:
// - 고칠 곳은 모두 프로젝트 폴더 안이어야 한다(라이브러리 소스·바깥은 거절). 앱의 명령도 다시 검사한다.
// - 여러 파일을 고치거나, 열지 않은 파일을 고치거나, 파일을 만들기·이름 바꾸기·삭제하면 목록을 보여 주고 확인받는다.
// - 열린 탭은 편집기에 넣는다(한 파일 한 번의 되돌리기). 한글 조합 중이면 조합이 끝난 뒤에 넣는다.
// - 열지 않은 파일은 디스크에서 바로 고친다.
// - 편집을 받은 때(확인 창 전)의 모습을 적어 둔다: 열린 탭은 그 글, 열지 않은 파일은 디스크의 표(stamp).
// - 적용은 두 단계다(확인 창이 떠 있는 동안 세 번째 파일이 바뀌었는데 앞의 두 파일만 바뀐 채 멈추지 않게).
//   (가) 준비: 확인 창 뒤, 아무것도 바꾸기 전에 모든 일을 검사하고 넣을 것을 미리 만든다. 열린 탭은 (조합이 끝나기를 기다린 뒤)
//       받은 때의 글과 같은지 보고 변경을 계산하고, 열지 않은 파일은 디스크를 읽어 표가 받은 때와 같은지 보고 새 글을 만든다.
//       만들기·이름 바꾸기·삭제는 앞선 일의 결과를 따져 이미 있음/없음을 본다. 하나라도 어긋나면 아무것도 바꾸지 않고 멈춘다
//       (그사이 Claude 세션이 고쳐 다시 읽힘, 사용자가 침 등 — 서버가 센 위치가 어긋나 엉뚱한 곳에 써 넣지 않게).
//   (나) 적용: 디스크 일을 차례대로 하고(디스크 파일은 받은 때의 표를 expected로 주고 쓴다), 열린 탭에는 맨 끝에 사이에 await 없이
//       한꺼번에 넣는다(넣기 바로 전에 문서가 준비 때와 같은 객체인지 다시 본다). 탭을 맨 끝에 넣으면 디스크 일이 실패했을 때 탭은
//       아직 그대로이고, 반쯤 넣은 탭을 자동 저장(초점이 떠날 때)이 디스크에 쓰는 일도 없다.
//   (다) 그래도 적용 도중에 실패하면(디스크 쓰기 오류, 그사이 바뀐 탭) 이번에 넣은 열린 탭은 넣기 전 글로 되돌리고, 디스크에서 이미
//       바뀐 것은 되돌리지 않되 상태 줄에 그 이름을 알린다(failureHandling: abort).
// - 한 항목에서 한 번에 하나만 적용한다. 확인 창이 떠 있는 동안은 항목의 나머지(편집기·나무·단축키)를 막는다.
// - 서버가 시킨 명령(command)은 아는 것(시그니처 도움말 열기: rust-analyzer.triggerParameterHints,
//   editor.action.triggerParameterHints)만 한다. 나머지는 하지 않고 알린다.

import { EditorView, StateField, StateEffect, ViewPlugin, gutter, GutterMarker, RangeSet, ChangeSet, Text, undo, undoDepth, indentUnit } from './vendor/codemirror/cm.js';
import { toOffset, toPosition, uriToPath, StaleError, CODES } from './rust-lsp.js';
import { pick, matchRank } from './rust-pick.js';
import { createState } from './rust-editor.js';

/** 코드 액션 전구를 묻기 전에 커서가 멈춰 있어야 하는 시간. */
const BULB_DELAY = 600;
const NOT_YET = '아직 분석하는 중입니다. 끝난 뒤에 다시 시도하세요.';

export const EDIT_CAPABILITIES = {
  workspace: {
    applyEdit: true,
    workspaceEdit: {
      documentChanges: true,
      // 앱 명령으로 실제로 하는 것만: 만들기(rust_file_create), 이름 바꾸기(rust_rename), 삭제(rust_remove, 휴지통)
      resourceOperations: ['create', 'rename', 'delete'],
      failureHandling: 'abort',
      normalizesLineEndings: true,
    },
  },
  textDocument: {
    rename: { dynamicRegistration: false, prepareSupport: true },
    codeAction: {
      dynamicRegistration: false,
      codeActionLiteralSupport: { codeActionKind: { valueSet: ['', 'quickfix', 'refactor', 'refactor.extract', 'refactor.inline', 'refactor.rewrite', 'source', 'source.organizeImports'] } },
      isPreferredSupport: true,
      disabledSupport: true,
      dataSupport: true,
      resolveSupport: { properties: ['edit'] },
    },
    formatting: { dynamicRegistration: false },
  },
};

const KIND_NAME = (kind = '') => (kind.startsWith('quickfix') ? '빠른 수정' : kind.startsWith('refactor.extract') ? '추출' : kind.startsWith('refactor.inline') ? '인라인'
  : kind.startsWith('refactor.rewrite') ? '다시 쓰기' : kind.startsWith('refactor') ? '리팩터링' : kind.startsWith('source') ? '소스' : '');
const KIND_ICON = (kind = '') => (kind.startsWith('quickfix') ? '!' : kind.startsWith('refactor') ? 'R' : kind.startsWith('source') ? 'S' : '·');

/** TextEdit[] → CodeMirror 변경 목록(그 문서 기준, 앞에서부터). 겹치면 오류. 줄 끝은 \n으로 맞춘다. */
export function editsToChanges(doc, edits) {
  const changes = (Array.isArray(edits) ? edits : []).filter((edit) => edit?.range?.start).map((edit, index) => {
    let from = toOffset(doc, edit.range.start), to = toOffset(doc, edit.range.end || edit.range.start);
    if (to < from) [from, to] = [to, from];
    return { from, to, insert: String(edit.newText ?? '').replace(/\r\n?/g, '\n'), index };
  });
  changes.sort((a, b) => a.from - b.from || a.to - b.to || a.index - b.index);
  for (let i = 1; i < changes.length; i++) if (changes[i].from < changes[i - 1].to) throw new Error('서로 겹치는 편집이 있어 적용하지 않았습니다.');
  return changes.map(({ from, to, insert }) => ({ from, to, insert }));
}

/** 앱이 BOM을 떼고 읽은 UTF-8 파일의 인코딩 이름(rust_file_read). */
export const BOM_ENCODING = 'UTF-8 BOM';

/**
 * rust-analyzer는 열지 않은(디스크의) 파일의 BOM(U+FEFF)도 0번 줄의 한 글자로 센다. 앱이 읽은 글에는 BOM이 없으므로
 * 0번 줄의 위치를 한 칸 당긴다(따로 띄운 rust-analyzer로 확인: `﻿pub fn report` 의 report가 8..14).
 */
export function withoutBom(edit) {
  const fix = (pos) => (pos && pos.line === 0 ? { ...pos, character: Math.max(0, (pos.character ?? 0) - 1) } : pos);
  return edit?.range ? { ...edit, range: { ...edit.range, start: fix(edit.range.start), end: fix(edit.range.end) } } : edit;
}

/**
 * 한글 조합이 끝나기를 기다린다(조합 중에는 문서를 밖에서 바꾸지 않는다). 조합 중이 아니게 되면 참.
 * 편집기가 없어졌거나(탭·항목을 닫음) 시간 제한(기본 5초)이 지나도록 조합 중이면 거짓 — 그때는 문서를 바꾸지 말 것.
 * compositionend를 듣고 한 번짜리 시간 제한만 건다(주기 타이머 없음). 조합이 끝나자마자 다음 글자를 조합하기 시작하면 또 기다린다.
 */
export function whenNotComposing(view, { timeout = 5000 } = {}) {
  const gone = () => !view || view.destroyed || view.dom?.isConnected === false;
  if (gone()) return Promise.resolve(false);
  if (!view.composing) return Promise.resolve(true);
  return new Promise((resolve) => {
    let timer = 0, over = false;
    const finish = (value) => {
      if (over) return;
      over = true;
      clearTimeout(timer);
      view.contentDOM.removeEventListener('compositionend', onEnd);
      resolve(value);
    };
    // compositionend 바로 뒤에는 CodeMirror가 아직 조합 중으로 볼 수 있다: 한 박자 뒤에 본다.
    function onEnd() { setTimeout(() => { if (gone()) finish(false); else if (!view.composing) finish(true); }, 0); }
    view.contentDOM.addEventListener('compositionend', onEnd);
    timer = setTimeout(() => finish(!gone() && !view.composing), timeout);
  });
}

/**
 * keep(확인 창)만 남기고 그것이 든 항목(.doc)의 나머지를 막는다(inert: 누르기·초점·글쇠가 가지 않는다).
 * 확인 창이 떠 있는 동안 편집기에서 Alt+Enter·F2 등으로 같은 고침이 또 들어가지 않게 한다. 푸는 함수를 돌려준다.
 */
function isolate(keep) {
  const top = keep.closest('.doc') || keep.parentElement;
  const changed = [];
  for (let node = keep; node && node !== top && node.parentElement; node = node.parentElement) {
    for (const sibling of node.parentElement.children) {
      if (sibling !== node && !sibling.inert) { sibling.inert = true; changed.push(sibling); }
    }
  }
  return () => { for (const node of changed) node.inert = false; };
}

// 코드 액션 전구(💡): 커서 줄 왼쪽 여백에 보인다.
const setBulb = StateEffect.define();
class BulbMarker extends GutterMarker {
  constructor(onClick) { super(); this.onClick = onClick; }
  eq(other) { return other instanceof BulbMarker; }
  toDOM() {
    const node = document.createElement('span');
    node.className = 'rust-bulb';
    node.textContent = '💡';
    node.title = '코드 작업 (Alt+Enter)';
    return node;
  }
}
const bulbField = StateField.define({
  create: () => -1,
  update(line, tr) {
    for (const effect of tr.effects) if (effect.is(setBulb)) return effect.value;
    // 글이 바뀌면 전구는 낡았다(다시 물을 때까지 감춘다).
    return tr.docChanged ? -1 : line;
  },
});

/**
 * 고치기 기능을 만든다. ide: rust.js가 준 창구.
 */
export function createEdit(ide) {
  const status = (text) => ide.setStatus(text);
  const caps = () => ide.lsp()?.serverCapabilities || {};
  let macroView = null, macroInfo = null;
  let applying = false; // WorkspaceEdit을 적용하는 중(확인 창 포함). 한 번에 하나만.

  // ───────── WorkspaceEdit ─────────

  /** WorkspaceEdit → 할 일 목록 [{ kind: 'edit'|'create'|'rename'|'delete', path, … }]. 알 수 없는 모양이면 오류. */
  function operations(edit) {
    const ops = [];
    const pathOf = (uri) => {
      const path = typeof uri === 'string' ? uriToPath(uri) : null;
      if (!path) throw new Error(`알 수 없는 주소입니다: ${String(uri).slice(0, 200)}`);
      return ide.norm(path);
    };
    if (Array.isArray(edit?.documentChanges)) {
      for (const change of edit.documentChanges) {
        if (!change || typeof change !== 'object') continue;
        if (change.kind === 'create') ops.push({ kind: 'create', path: pathOf(change.uri), options: change.options || {} });
        else if (change.kind === 'rename') ops.push({ kind: 'rename', path: pathOf(change.oldUri), to: pathOf(change.newUri), options: change.options || {} });
        else if (change.kind === 'delete') ops.push({ kind: 'delete', path: pathOf(change.uri), options: change.options || {} });
        else if (change.textDocument && Array.isArray(change.edits)) {
          ops.push({ kind: 'edit', path: pathOf(change.textDocument.uri), uri: change.textDocument.uri, version: change.textDocument.version ?? null, edits: change.edits });
        } else throw new Error('알 수 없는 편집이 있어 적용하지 않았습니다.');
      }
    } else if (edit?.changes && typeof edit.changes === 'object') {
      for (const [uri, edits] of Object.entries(edit.changes)) if (Array.isArray(edits)) ops.push({ kind: 'edit', path: pathOf(uri), uri, version: null, edits });
    }
    return ops.filter((op) => op.kind !== 'edit' || op.edits.length);
  }

  const CHANGED = '그사이 문서가 바뀌어 적용하지 않았습니다. 다시 시도하세요.';
  /** 서버에 연 탭들의 지금 판(주소 → 판). */
  const versions = (lsp) => new Map(ide.tabs().map((tab) => [tab.uri, lsp.version(tab.uri)]));

  /**
   * 묻는 창(새 이름, 코드 액션)으로 초점이 가면 자동 저장이 돌고, "저장할 때 포맷"을 켰으면 글이 바뀌어 받아 둔 위치가 낡는다:
   * 창을 띄우기 전에 저장을 먼저 끝낸다. 저장하지 못했어도 이어 간다(포맷은 끝났으므로 다시 저장해도 글이 바뀌지 않는다).
   */
  async function settle(tab) {
    if (ide.options.formatOnSave && ide.autosave()) await ide.autosaveTab(tab);
  }

  /** 이 편집(ops[index])이 받은 때의 어느 파일에 대한 것인지: 앞선 이름 바꾸기를 거꾸로 따라간다. 이 편집 안에서 만든 파일이면 created. */
  function originOf(ops, index) {
    let path = ops[index].path;
    for (let k = index - 1; k >= 0; k--) {
      const op = ops[k];
      if (op.kind === 'rename' && ide.within(op.to, path)) path = ide.norm(op.path + path.slice(ide.norm(op.to).length));
      else if (op.kind === 'create' && ide.lower(op.path) === ide.lower(path)) return { path, created: true };
    }
    return { path, created: false };
  }

  /**
   * 편집을 받은 때의 모습을 적어 둔다(확인 창 전). 분석 서버는 분석 중인 열린 탭이면 그 탭의 글로, 아니면 디스크의 글로 위치를 셌다.
   *   tabs: 탭 → { doc, fromDisk }(받은 때의 글, 서버가 디스크의 글로 셌는지. 이름 바꾸기로 탭의 경로가 바뀌어도 탭을 따라간다)
   *   disk: 받은 때의 경로(소문자) → 디스크의 표(stamp). 이 편집 안에서 만든 파일은 만들 때 받은 표를 넣는다.
   * 분석하지 않는 열린 탭(Cargo.toml, 큰 파일 등)은 서버가 디스크로 셌으므로 디스크와 같을 때만 받는다(고친 상태·충돌이면 거절).
   */
  async function snapshot(ops, seen) {
    const lsp = ide.lsp();
    const tabs = new Map(), disk = new Map();
    const diskPaths = [], sameAsDisk = [];
    ops.forEach((op, index) => {
      if (op.kind !== 'edit') return;
      const { path, created } = originOf(ops, index);
      op.origin = path;
      op.created = created;
    });
    for (const op of ops) {
      if (op.kind !== 'edit' || op.created) continue;
      let tab = ide.tabFor(op.origin);
      const known = !!(tab?.view && lsp?.isOpen(tab.uri)); // 서버가 이 탭의 글을 알고 있었다
      if (tab && !tab.loaded) await ide.load(tab); // 되살린 뒤 아직 읽지 않은 탭
      if (tab && !ide.tabs().includes(tab)) tab = null;
      if (tab?.view) {
        if (tab.readonly) throw new Error(`읽기 전용 파일입니다: ${ide.relative(tab.path)}`);
        if (known) {
          const now = lsp.version(tab.uri);
          const counted = op.version ?? seen?.get(tab.uri);
          if (counted != null && now != null && counted !== now) throw new StaleError();
        } else if (!tabs.has(tab)) {
          if (tab.dirty || tab.conflict || tab.deleted) throw new Error(`${ide.relative(tab.path)}: 저장하지 않은 변경이 있어 적용하지 않았습니다(분석 서버는 디스크에 저장된 내용을 기준으로 분석합니다). 저장한 뒤 다시 시도하세요.`);
          sameAsDisk.push(tab);
        }
        if (!tabs.has(tab)) tabs.set(tab, { doc: tab.view.state.doc, fromDisk: !known });
      } else if (!disk.has(ide.lower(op.origin))) {
        disk.set(ide.lower(op.origin), null);
        diskPaths.push(op.origin);
      }
    }
    const asked = [...diskPaths, ...sameAsDisk.map((tab) => tab.path)];
    if (asked.length) {
      const stamps = await ide.invoke('rust_stamps', { root: ide.root(), paths: asked });
      diskPaths.forEach((path, i) => disk.set(ide.lower(path), stamps[i] ?? null));
      sameAsDisk.forEach((tab, i) => {
        if (stamps[diskPaths.length + i] !== tab.stamp) throw new Error(`${ide.relative(tab.path)}: 디스크에서 바뀐 파일입니다. 탭을 다시 불러온 뒤에 다시 시도하세요.`);
      });
    }
    return { tabs, disk };
  }

  /** 확인 창: 고칠 파일 목록을 보이고 [적용]/[취소]를 받는다. 떠 있는 동안 항목의 나머지와 단축키를 막는다. */
  function confirmOps(title, ops, name = '') {
    const make = ide.make;
    // jdtls는 가까이 있는 여러 곳을 편집 하나로 묶어 준다: 이름 바꾸기면 새 글에 든 새 이름을 센다.
    const word = name ? new RegExp(`(?<![\\p{L}\\p{N}_$])${name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}(?![\\p{L}\\p{N}_$])`, 'gu') : null;
    const places = (edits) => edits.reduce((sum, edit) => sum + Math.max(1, word ? (String(edit?.newText ?? '').match(word) || []).length : 1), 0);
    return new Promise((resolve) => {
      const shade = make('div', 'rust-confirm-shade');
      const box = make('div', 'rust-confirm');
      const list = make('div', 'rust-confirm-list');
      for (const op of ops) {
        const row = make('div', 'rust-confirm-row');
        const rel = ide.relative(op.path);
        if (op.kind === 'edit') {
          const tab = ide.tabFor(op.origin || op.path);
          row.append(ide.fileIcon(op.path), make('span', 'rust-confirm-path', rel), make('span', 'rust-dim', `${places(op.edits)}곳 · ${tab?.view ? '열린 탭' : '디스크'}`));
        } else if (op.kind === 'create') row.append(make('b', 'rust-confirm-op', '만들기'), make('span', 'rust-confirm-path', rel));
        else if (op.kind === 'rename') row.append(make('b', 'rust-confirm-op', '이름 바꾸기'), make('span', 'rust-confirm-path', `${rel} → ${ide.relative(op.to)}`));
        else {
          row.append(make('b', 'rust-confirm-op warn', '삭제'), make('span', 'rust-confirm-path', `${rel} (휴지통으로)`));
          // 지울 것 안에 저장하지 않은 열린 탭이 있으면 알린다(그 변경도 함께 사라진다).
          if (ide.tabs().some((tab) => tab.view && tab.dirty && ide.within(op.path, tab.path))) row.append(make('span', 'rust-confirm-loss', '저장하지 않은 변경도 함께 사라집니다'));
        }
        list.append(row);
      }
      const files = new Set(ops.map((op) => ide.lower(op.path))).size;
      const apply = make('button', 'rust-confirm-ok', '적용');
      const cancel = make('button', '', '취소');
      const back = document.activeElement; // 창을 닫으면 초점을 있던 곳(대개 편집기)으로 돌려준다(그래야 곧바로 Ctrl+Z로 되돌릴 수 있다).
      let release = () => {}, over = false;
      const finish = (ok) => {
        if (over) return;
        over = true;
        release();
        shade.remove();
        resolve(ok);
        const view = ide.current()?.view;
        if (back && back !== document.body && back.isConnected) back.focus();
        else view?.focus();
      };
      apply.onclick = () => finish(true);
      cancel.onclick = () => finish(false);
      const actions = make('div', 'rust-confirm-actions');
      actions.append(apply, cancel);
      box.append(make('div', 'rust-confirm-title', title), make('div', 'rust-dim', `파일 ${files}개를 수정합니다. 열린 탭은 편집기에서 되돌릴 수 있고, 열지 않은 파일은 디스크에 바로 저장합니다.`), list, actions);
      shade.addEventListener('keydown', (ev) => {
        // 떠 있는 동안에는 글쇠를 이 항목·앱의 단축키로 보내지 않는다(편집기의 Alt+Enter, Ctrl+S 등).
        ev.stopPropagation();
        if (ev.isComposing || ev.keyCode === 229) return;
        if (ev.key === 'Escape') { ev.preventDefault(); finish(false); return; }
        // 새로 고침(F5·Ctrl+R) 같은 브라우저 기본 동작도 막는다. 버튼 사이 이동(Tab)과 누르기(Enter·Space), 복사는 그대로.
        const key = String(ev.key || '').toLowerCase();
        if (/^f\d+$/.test(key) || ((ev.ctrlKey || ev.altKey || ev.metaKey) && key !== 'c')) ev.preventDefault();
      });
      // 바깥(어두운 바탕)을 눌러도 초점이 확인 창을 떠나지 않게.
      shade.addEventListener('mousedown', (ev) => { if (ev.target === shade) ev.preventDefault(); });
      shade.append(box);
      ide.pickHost().append(shade);
      release = isolate(shade);
      apply.focus();
    });
  }

  /**
   * WorkspaceEdit을 적용한다. 돌려주는 것: { applied, failureReason }(workspace/applyEdit의 답 모양).
   *   title — 확인 창의 제목, name — 이름 바꾸기면 새 이름(확인 창에서 바뀌는 곳을 센다)
   *   seen — 서버에 묻기 전의 판(versions()). 편집에 판 번호가 없을 때(jdtls) 그사이 바뀐 탭을 이것으로 알아본다
   */
  async function applyWorkspaceEdit(edit, { title = '코드 수정', name = '', seen = null } = {}) {
    // 한 번에 하나만: 확인 창이 떠 있거나 적용하는 중에 온 것은 거절한다(같은 고침이 두 번 들어가지 않게).
    if (applying) {
      const reason = '다른 수정 사항을 적용하는 중입니다. 끝난 뒤에 다시 시도하세요.';
      status(reason);
      return { applied: false, failureReason: reason };
    }
    applying = true;
    try {
      return await applyNow(edit, title, name, seen);
    } finally {
      applying = false;
    }
  }

  async function applyNow(edit, title, name, seen) {
    const root = ide.root();
    let ops, guards;
    try {
      ops = operations(edit);
      if (!ops.length) return { applied: true };
      // 검사: 모두 프로젝트 안. 그리고 받은 때의 모습을 적어 둔다(읽기 전용 탭·낡은 판·분석하지 않는 탭의 변경은 여기서 거절).
      for (const op of ops) {
        for (const path of [op.path, op.to].filter(Boolean)) {
          if (!ide.within(root, path) || ide.lower(path) === ide.lower(root)) throw new Error(`프로젝트 밖의 파일은 수정할 수 없습니다: ${path}`);
        }
      }
      guards = await snapshot(ops, seen);
    } catch (err) {
      const reason = err instanceof StaleError ? CHANGED : String(err?.message || err);
      status(reason);
      return { applied: false, failureReason: reason };
    }
    const current = ide.current();
    const onlyHere = ops.every((op) => op.kind === 'edit' && current?.view && ide.lower(op.path) === current.key);
    if (!onlyHere && !(await confirmOps(title, ops, name))) { status('적용하지 않았습니다.'); return { applied: false, failureReason: '사용자가 취소함' }; }
    // (가) 준비: 아무것도 바꾸기 전에 모두 검사한다. 하나라도 어긋나면 아무것도 바꾸지 않고 멈춘다.
    let plan;
    try {
      plan = await prepare(ops, guards);
    } catch (err) {
      const reason = refusal(err);
      status(reason);
      return { applied: false, failureReason: reason };
    }
    // (나) 적용(준비가 모두 통과했다). (다) 도중에 실패하면 넣은 탭은 되돌리고, 디스크에서 이미 바뀐 것을 알린다.
    const result = await commit(plan);
    if (!result.ok) {
      const reason = `${ide.relative(result.path)}: ${result.message}`;
      const changed = result.changed.length ? ` 디스크에서 이미 바뀐 것: ${result.changed.join(', ')}.` : ' 디스크에서 바뀐 파일은 없습니다.';
      const reverted = result.reverted ? ' 열린 탭은 적용 전으로 되돌렸습니다.' : '';
      const kept = result.kept.length ? ` 되돌리지 못한 탭: ${result.kept.map((tab) => ide.relative(tab.path)).join(', ')}.` : '';
      status(`적용 중에 중단되었습니다 — ${reason}${changed}${reverted}${kept}`);
      await ide.relist();
      return { applied: false, failureReason: `${reason}${changed}` };
    }
    // 열린 탭에 넣은 것은 자동 저장이 켜져 있으면 바로 저장한다(열지 않은 파일은 이미 디스크에 썼다: 둘이 엇갈리지 않게).
    // 저장이 끝난 뒤에 나무를 다시 읽는다(저장 중의 임시 파일이 나무에 끼지 않게).
    if (ide.autosave()) await Promise.all(result.touched.map((tab) => ide.autosaveTab(tab)));
    await ide.relist();
    const files = new Set(ops.map((op) => ide.lower(op.to || op.path))).size;
    if (!onlyHere) status(`${title}: 파일 ${files}개를 수정했습니다.`);
    return { applied: true };
  }

  /** 준비에서 어긋난 것(아무것도 바꾸지 않았다). stale: 받은 때 뒤에 바뀐 것, where: '열린 탭' | '디스크'. */
  class Refused extends Error {
    constructor(path, message, { stale = false, where = '' } = {}) {
      super(message);
      this.path = path;
      this.stale = stale;
      this.where = where;
    }
  }

  /** 준비에서 멈춘 까닭을 상태 줄의 글로. */
  function refusal(err) {
    if (!(err instanceof Refused)) return `적용하지 않았습니다 — ${String(err?.message || err)} 아무 파일도 바꾸지 않았습니다.`;
    const rel = ide.relative(err.path);
    if (err.stale) return `그사이 바뀌어 적용하지 않았습니다 — ${rel}${err.where ? `(${err.where})` : ''}. 아무 파일도 바꾸지 않았습니다. 다시 시도하세요.`;
    return `적용하지 않았습니다 — ${rel}: ${err.message} 아무 파일도 바꾸지 않았습니다.`;
  }

  /** 새로 만드는 파일의 인코딩·줄 끝(줄 끝은 나무에서 만든 새 파일과 같은 규칙). */
  const newFile = () => ({ encoding: 'UTF-8', eol: ide.newEol() });

  /**
   * (가) 준비: 아무것도 바꾸지 않고 모든 일을 검사하고 넣을 것을 미리 만든다. 어긋나면 Refused를 던진다.
   *   guards: snapshot()이 적어 둔 받은 때의 모습.
   * 돌려주는 것:
   *   steps — 디스크 일(차례대로): { kind: 'write'|'create'|'overwrite'|'rename'|'delete', path, to?, key?, text?, encoding?, eol?, options? }
   *   tabs — 탭 → { tab, view, doc(준비 때의 글 객체), changes(그 탭에 넣을 변경을 하나로 합친 것), doomed(이 편집이 지울 파일) }
   *   files — 파일 열쇠 → { stamp }(디스크에 쓸 때 처음 줄 expected)
   */
  async function prepare(ops, guards) {
    const root = ide.root();
    const steps = [];
    const tabs = new Map();
    // 열지 않은 파일의 글: 열쇠는 받은 때 경로의 소문자, 이 편집 안에서 만든 파일은 'new:차례'.
    const files = new Map();
    // 앞선 일이 남긴 것(아직 하지 않았으니 디스크에는 없다): { kind: 'here', path, key } | { kind: 'gone', path } | { kind: 'moved', from, to }
    const events = [];
    const stamps = new Map();
    const stampOf = async (path) => {
      const key = ide.lower(path);
      if (!stamps.has(key)) stamps.set(key, ((await ide.invoke('rust_stamps', { root, paths: [path] }).catch(() => [null])) || [null])[0] ?? null);
      return stamps.get(key);
    };
    /** 앞선 일을 거꾸로 따라가, 지금 차례에서 그 경로가 무엇인지: { gone } | { key }(이 편집에서 만든 것) | { disk: 받은 때의 경로 } */
    const where = (given) => {
      let path = given;
      for (let k = events.length - 1; k >= 0; k--) {
        const ev = events[k];
        if (ev.kind === 'here' && ide.lower(ev.path) === ide.lower(path)) return { key: ev.key };
        if (ev.kind === 'gone' && ide.within(ev.path, path)) return { gone: true };
        if (ev.kind === 'moved') {
          if (ide.within(ev.to, path)) path = ide.norm(ev.from + path.slice(ide.norm(ev.to).length));
          else if (ide.within(ev.from, path)) return { gone: true };
        }
      }
      return { disk: path };
    };
    /** 지금 차례에서 그 경로에 파일이나 폴더가 있는지. 디스크는 표(파일)를 보고, 없으면 부모 폴더의 목록(폴더)을 본다. */
    const exists = async (given) => {
      const at = where(given);
      if (at.gone) return false;
      if (at.key) return true;
      if ((await stampOf(at.disk)) != null) return true;
      const name = ide.lower(ide.nameOf(at.disk));
      const entries = await ide.invoke('code_list', { dir: ide.dirOf(at.disk) }).catch(() => []);
      // 폴더 하나만 품은 폴더는 목록에서 'a/b'처럼 이어 보인다: 첫 조각이 그 이름이다.
      return (Array.isArray(entries) ? entries : []).some((entry) => ide.lower(String(entry?.name || '').split('/')[0]) === name);
    };
    /** 그 경로(받은 때의 것)가 이 편집의 일을 모두 거친 뒤 어디에 있는지. 지워지면 null. */
    const fate = (origin) => {
      let path = origin;
      for (const ev of events) {
        if (ev.kind === 'moved' && ide.within(ev.from, path)) path = ide.norm(ev.to + path.slice(ide.norm(ev.from).length));
        else if (ev.kind === 'gone' && ide.within(ev.path, path)) return null;
      }
      return path;
    };
    const change = (path, doc, edits) => {
      try {
        return ChangeSet.of(editsToChanges(doc, edits), doc.length);
      } catch (err) {
        throw new Refused(path, String(err?.message || err));
      }
    };

    for (let index = 0; index < ops.length; index++) {
      const op = ops[index];
      if (op.kind === 'edit') {
        const at = where(op.path);
        if (at.gone) throw new Refused(op.path, '이 편집의 앞 단계에서 옮기거나 삭제한 파일입니다.');
        let tab = at.disk ? ide.tabFor(at.disk) : null;
        if (tab && !tab.loaded) await ide.load(tab); // 되살린 뒤 아직 읽지 않은 탭(대개 snapshot이 이미 읽었다)
        if (tab && !ide.tabs().includes(tab)) tab = null;
        // 받은 때 열린 탭이었는데 그사이 닫혔다(받은 때의 글을 알 길이 없다).
        if (!tab && at.disk && [...guards.tabs.keys()].some((seen) => ide.lower(seen.path) === ide.lower(at.disk))) {
          throw new Refused(op.path, '탭이 닫혔습니다.', { stale: true, where: '열린 탭' });
        }
        if (tab?.view) {
          // 열린 탭: 조합이 끝나기를 기다린 뒤 받은 때의 글과 같은지 본다. 같은 탭을 고치는 일이 또 오면 앞의 결과에 잇는다.
          let entry = tabs.get(tab);
          if (!entry) {
            const view = tab.view;
            if (!(await whenNotComposing(view))) throw new Refused(op.path, '한글 조합이 끝나지 않았거나 탭이 닫혔습니다.');
            if (tab.view !== view || !ide.tabs().includes(tab)) throw new Refused(op.path, '탭이 닫혔습니다.', { stale: true, where: '열린 탭' });
            const seen = guards.tabs.get(tab);
            // 받은 때에 없던 탭(그사이 열린 탭)이거나 그사이 글이 바뀌었다: 서버가 센 위치가 어긋난다.
            if (!seen || !view.state.doc.eq(seen.doc)) throw new Refused(op.path, '', { stale: true, where: '열린 탭' });
            if (tab.readonly) throw new Refused(op.path, '읽기 전용 파일입니다.');
            entry = { tab, view, doc: view.state.doc, next: view.state.doc, changes: null, fromDisk: seen.fromDisk, origin: at.disk, doomed: false };
            tabs.set(tab, entry);
          }
          // 분석하지 않는 탭이면 서버는 디스크의 글(BOM 포함)로 셌다.
          const edits = entry.fromDisk && tab.encoding === BOM_ENCODING ? op.edits.map(withoutBom) : op.edits;
          const next = change(op.path, entry.next, edits);
          entry.changes = entry.changes ? entry.changes.compose(next) : next;
          entry.next = next.apply(entry.next);
          continue;
        }
        // 열지 않은 파일: 처음 고칠 때 디스크에서 읽어 표가 받은 때와 같은지 보고, 그 뒤로는 앞의 결과에 잇는다.
        let key = at.key;
        if (!key) {
          key = ide.lower(at.disk);
          if (!files.has(key)) {
            let file;
            try {
              file = await ide.invoke('rust_file_read', { root, path: at.disk });
            } catch (err) {
              throw new Refused(op.path, `읽지 못했습니다: ${firstLine(err?.message || err)}`);
            }
            if (file.readonly) throw new Refused(op.path, '읽기 전용 파일입니다.');
            if (file.lossy) throw new Refused(op.path, '읽지 못한 글자가 있는 파일이라 수정하지 않았습니다.');
            const expected = guards.disk.get(key);
            // 받은 때 "이 편집 안에서 만들 파일"로 보았는데 이미 있어 만들기를 건너뛴 것(ignoreIfExists)은 받은 때의 표가 따로 없다.
            const stale = expected === undefined ? !op.created : expected == null || file.stamp !== expected;
            if (stale) throw new Refused(op.path, '', { stale: true, where: '디스크' });
            files.set(key, { text: file.text, encoding: file.encoding, eol: file.eol, stamp: file.stamp });
          }
        }
        const file = files.get(key);
        // 이 편집 안에서 만든 파일 자리에 (지워진 파일의) 탭이 열려 있으면 둘이 엇갈린다.
        if (at.key && ide.tabFor(op.path)?.view) throw new Refused(op.path, '새로 만들 파일 자리에 열린 탭이 있습니다.');
        const doc = Text.of(file.text.split('\n'));
        const edits = file.encoding === BOM_ENCODING ? op.edits.map(withoutBom) : op.edits;
        file.text = change(op.path, doc, edits).apply(doc).toString();
        steps.push({ kind: 'write', path: op.path, key, text: file.text, encoding: file.encoding, eol: file.eol });
        continue;
      }
      if (op.kind === 'create') {
        const here = await exists(op.path);
        if (here) {
          if (op.options.ignoreIfExists && !op.options.overwrite) continue; // 있는 것을 그대로 둔다
          if (!op.options.overwrite) throw new Refused(op.path, '이미 있는 파일입니다.');
        }
        const key = `new:${index}`;
        files.set(key, { text: '', ...newFile(), stamp: null });
        steps.push({ kind: here ? 'overwrite' : 'create', path: op.path, key });
        events.push({ kind: 'here', path: op.path, key });
        continue;
      }
      if (op.kind === 'rename') {
        // 대소문자만 바꾸는 것(Windows에서는 같은 파일)은 "이미 있음"으로 보지 않는다.
        // rename의 overwrite·delete의 recursive 옵션은 따로 다루지 않는다(덮어쓰지 않고 멈춘다 / 폴더는 통째로 휴지통으로).
        if (ide.lower(op.to) !== ide.lower(op.path) && (await exists(op.to))) {
          if (op.options.ignoreIfExists && !op.options.overwrite) continue;
          throw new Refused(op.to, '옮길 곳에 이미 파일이 있습니다.');
        }
        if (!(await exists(op.path))) throw new Refused(op.path, '옮길 파일이 없습니다.', { stale: true, where: '디스크' });
        steps.push({ kind: 'rename', path: op.path, to: op.to });
        events.push({ kind: 'moved', from: op.path, to: op.to });
        continue;
      }
      if (op.kind === 'delete') {
        if (!(await exists(op.path))) {
          if (op.options.ignoreIfNotExists) continue;
          throw new Refused(op.path, '삭제할 파일이 없습니다.', { stale: true, where: '디스크' });
        }
        steps.push({ kind: 'delete', path: op.path, options: op.options });
        events.push({ kind: 'gone', path: op.path });
      }
    }
    // 마지막 await 뒤: 넣을 탭이 모두 그대로인지 한 번 더 본다(준비하는 사이 사용자가 쳤거나 다시 읽혔으면 멈춘다).
    for (const entry of tabs.values()) {
      const { tab, view } = entry;
      if (tab.view !== view || !ide.tabs().includes(tab)) throw new Refused(tab.path, '탭이 닫혔습니다.', { stale: true, where: '열린 탭' });
      if (view.composing || view.state.doc !== entry.doc) throw new Refused(tab.path, '', { stale: true, where: '열린 탭' });
      // 이 편집이 그 파일(또는 든 폴더)을 지운다: 지울 때 탭이 닫히므로 넣지 않는다.
      entry.doomed = fate(entry.origin) == null;
    }
    return { steps, tabs, files };
  }

  /**
   * (나) 적용: 디스크 일을 차례대로 한 뒤, 열린 탭에는 사이에 await 없이 한꺼번에 넣는다.
   * 돌려주는 것: 성공 { ok: true, touched: 넣은 탭[] } / 실패 { ok: false, path, message, changed: 디스크에서 이미 바뀐 것[], reverted, kept: 되돌리지 못한 탭[] }
   */
  async function commit(plan) {
    const root = ide.root();
    const changed = [];
    const note = (text) => { if (!changed.includes(text)) changed.push(text); };
    // 파일 열쇠 → 다음 쓰기에 줄 expected(처음에는 준비 때 읽은 표, 쓰거나 만들면 그때 받은 새 표)
    const expect = new Map([...plan.files].map(([key, file]) => [key, file.stamp ?? null]));
    for (const step of plan.steps) {
      try {
        await runStep(step, root, expect, note);
      } catch (err) {
        return { ok: false, path: step.path, message: String(err?.message || err), changed, reverted: false, kept: [] };
      }
    }
    // 열린 탭: 넣기 바로 전에 준비 때와 같은 문서 객체인지 다시 본다(디스크 일을 기다리는 사이 사용자가 쳤을 수 있다).
    const done = [];
    for (const entry of plan.tabs.values()) {
      if (entry.doomed) continue;
      const { tab, view } = entry;
      let problem = '';
      if (tab.view !== view || !ide.tabs().includes(tab)) problem = '탭이 닫혔습니다.';
      else if (view.composing) problem = '한글을 입력하는 중이라 적용하지 않았습니다.';
      else if (view.state.doc !== entry.doc) problem = '그사이 내용이 바뀌어 적용하지 않았습니다.';
      if (!problem) {
        try {
          view.dispatch({ changes: entry.changes, userEvent: 'input.lsp' });
          done.push({ entry, after: view.state.doc, depth: undoDepth(view.state) });
          continue;
        } catch (err) {
          problem = String(err?.message || err);
        }
      }
      const kept = revert(done);
      return { ok: false, path: tab.path, message: problem, changed, reverted: done.length > kept.length, kept };
    }
    return { ok: true, touched: done.map(({ entry }) => entry.tab) };
  }

  /**
   * 이번에 넣은 열린 탭을 넣기 전 글로 되돌린다(넣은 바로 뒤, 같은 차례 안이라 다른 변경·조합이 끼지 않았다).
   * 넣은 일이 되돌리기 기록의 맨 위에 그대로 있으면 되돌리기(undo)로 빼서, Ctrl+Z가 반쯤 넣은 편집을 다시 살리지 않게 한다.
   * 아니면 역변경을 넣는다. 되돌리지 못한 탭을 돌려준다.
   */
  function revert(done) {
    const kept = [];
    for (const { entry, after, depth } of [...done].reverse()) {
      const { view } = entry;
      if (view.composing || view.state.doc !== after) { kept.push(entry.tab); continue; }
      if (undoDepth(view.state) === depth && undo(view) && view.state.doc.eq(entry.doc)) continue;
      if (view.state.doc === after) view.dispatch({ changes: entry.changes.invert(entry.doc), userEvent: 'input.lsp' });
      if (!view.state.doc.eq(entry.doc)) kept.push(entry.tab);
    }
    return kept;
  }

  /** 디스크 일 하나. 바뀐 것은 note로 알린다(실패했을 때 상태 줄에 이름을 보인다). */
  async function runStep(step, root, expect, note) {
    const rel = ide.relative(step.path);
    const stampOf = async (path) => (await ide.invoke('rust_stamps', { root, paths: [path] }).catch(() => [null]))[0] ?? null;
    if (step.kind === 'write') {
      let stamp;
      try {
        stamp = await ide.invoke('rust_file_write', { root, path: step.path, text: step.text, encoding: step.encoding, eol: step.eol, expected: expect.get(step.key) ?? null });
      } catch (err) {
        if (String(err).startsWith('changed-on-disk')) throw new Error('읽은 뒤에 디스크에서 바뀌어 저장하지 않았습니다.');
        if (String(err).startsWith('deleted-on-disk')) throw new Error('읽은 뒤에 디스크에서 삭제되어 저장하지 않았습니다.');
        throw err;
      }
      expect.set(step.key, stamp);
      ide.fileWritten(step.path);
      note(rel);
      return;
    }
    if (step.kind === 'create') {
      expect.set(step.key, await ide.invoke('rust_file_create', { root, path: step.path }));
      note(`${rel}(만듦)`);
      return;
    }
    if (step.kind === 'overwrite') {
      expect.set(step.key, await ide.invoke('rust_file_write', { root, path: step.path, text: '', ...newFile(), expected: null }));
      ide.fileWritten(step.path);
      note(rel);
      return;
    }
    if (step.kind === 'rename') {
      await ide.invoke('rust_rename', { root, from: step.path, to: step.to });
      ide.retarget(step.path, step.to);
      note(`${rel} → ${ide.relative(step.to)}`);
      return;
    }
    if (step.kind === 'delete') {
      try {
        await ide.invoke('rust_remove', { root, path: step.path, permanent: false });
        note(`${rel}(삭제함)`);
      } catch (err) {
        if (step.options.ignoreIfNotExists && (await stampOf(step.path)) == null && !String(err).startsWith('trash-unavailable')) return;
        if (String(err).startsWith('trash-unavailable')) throw new Error('휴지통으로 보낼 수 없는 곳이라 삭제하지 않았습니다.');
        throw err;
      }
      await ide.closeInside(step.path);
    }
  }

  // ───────── 명령(서버가 시킨 것) ─────────

  /** 아는 명령만 한다. 했으면 참. seen: 명령을 받기 전의 판(명령이 품은 편집을 적용할 때 견준다). */
  function runCommand(view, command, seen = null) {
    const name = typeof command?.command === 'string' ? command.command : '';
    if (!name) return false;
    // 시그니처 도움말 열기: rust-analyzer는 함수 완성 항목에 rust-analyzer.triggerParameterHints를 붙인다
    // (클라이언트가 experimental.commands에 그 이름을 밝혔을 때만 — rust-complete.js).
    if (name === 'rust-analyzer.triggerParameterHints' || name === 'editor.action.triggerParameterHints') { if (view) ide.signatureHelp?.(view); return true; }
    // 언어마다 아는 명령(Java: java.apply.workspaceEdit, 서버가 밝힌 명령은 workspace/executeCommand로)
    if (ide.serverCommand?.(view, command, { applyWorkspaceEdit: (edit, opts) => applyWorkspaceEdit(edit, { ...opts, seen }) })) return true;
    status(`분석 서버의 명령은 실행하지 않았습니다: ${name.slice(0, 80)}`);
    return false;
  }

  // ───────── 이름 바꾸기(F2) ─────────

  async function rename(view) {
    const lsp = ide.lsp();
    const tab = ide.tabOf(view);
    if (!lsp || !tab || !lsp.isOpen(tab.uri)) { status('분석 서버가 준비되지 않았습니다.'); return; }
    if (tab.readonly) { status('읽기 전용 파일입니다.'); return; }
    if (!caps().renameProvider) { status('분석 서버가 이름 바꾸기를 지원하지 않습니다.'); return; }
    await settle(tab);
    if (tab.view !== view || view.composing) return;
    const pos = view.state.selection.main.head;
    const position = toPosition(view.state.doc, pos);
    let from = null, to = null, placeholder = '';
    if (caps().renameProvider?.prepareProvider) {
      let prep;
      try {
        prep = await lsp.requestFor(tab.uri, 'textDocument/prepareRename', { textDocument: { uri: tab.uri }, position }, { timeout: 8000 });
      } catch (err) {
        if (!(err instanceof StaleError)) status(ide.analyzing() ? NOT_YET : `이름을 바꿀 수 없습니다: ${firstLine(err?.message || err)}`);
        return;
      }
      if (!prep) { status(ide.analyzing() ? NOT_YET : '여기서는 이름을 바꿀 수 없습니다.'); return; }
      const range = prep.range || (prep.start ? prep : null);
      if (range) { from = toOffset(view.state.doc, range.start); to = toOffset(view.state.doc, range.end); }
      if (typeof prep.placeholder === 'string') placeholder = prep.placeholder;
    }
    if (from == null) {
      const word = view.state.wordAt(pos);
      if (!word) { status('이름 위에서 F2를 누르세요.'); return; }
      ({ from, to } = word);
    }
    if (!placeholder) placeholder = view.state.sliceDoc(from, to);
    const version = lsp.version(tab.uri);
    const name = await ide.ask('새 이름', '', placeholder);
    if (!name || name === placeholder) return;
    const live = ide.lsp();
    if (!live || live.version(tab.uri) !== version) { status('그사이 문서가 바뀌었습니다. 다시 시도하세요.'); return; }
    let edit;
    const seen = versions(live);
    try {
      status(`이름을 바꾸는 중… (${placeholder} → ${name})`);
      edit = await live.requestFor(tab.uri, 'textDocument/rename', { textDocument: { uri: tab.uri }, position, newName: name }, { timeout: 60000 });
    } catch (err) {
      const why = firstLine(err?.message || err);
      status(err instanceof StaleError ? '그사이 문서가 바뀌었습니다. 다시 시도하세요.' : `이름을 바꾸지 못했습니다: ${/^internal error\.?$/i.test(why) ? '분석 서버에서 오류가 났습니다. 구문 오류가 있으면 먼저 수정하세요.' : why}`);
      return;
    }
    if (!edit) { status('바꿀 곳이 없습니다.'); return; }
    const result = await applyWorkspaceEdit(edit, { title: `이름 바꾸기: ${placeholder} → ${name}`, name, seen });
    if (result.applied) status(`이름을 바꿨습니다: ${placeholder} → ${name}`);
  }

  // ───────── 코드 액션(Alt+Enter, 💡) ─────────

  /** 그 범위의 코드 액션을 묻는다. auto: 커서가 멈췄을 때 저절로 묻는 것(전구). */
  async function fetchActions(view, { auto = false, signal } = {}) {
    const lsp = ide.lsp();
    const tab = ide.tabOf(view);
    if (!lsp || !tab || !lsp.isOpen(tab.uri) || !caps().codeActionProvider) return null;
    const { from, to } = view.state.selection.main;
    const doc = view.state.doc;
    const range = { start: toPosition(doc, from), end: toPosition(doc, to) };
    const diagnostics = ide.diagnosticsAt(tab, range.start.line, range.end.line);
    const result = await lsp.requestFor(tab.uri, 'textDocument/codeAction', {
      textDocument: { uri: tab.uri }, range, context: { diagnostics, triggerKind: auto ? 2 : 1 },
    }, { signal, timeout: auto ? 8000 : 20000 });
    return (Array.isArray(result) ? result : []).filter((action) => action && typeof action.title === 'string');
  }

  async function showActions(view) {
    if (view.composing) return;
    const tab = ide.tabOf(view);
    if (!ide.lsp() || !tab) { status('분석 서버가 준비되지 않았습니다.'); return; }
    await settle(tab);
    if (tab.view !== view || view.composing) return;
    const lsp = ide.lsp();
    const seen = lsp ? versions(lsp) : null;
    let actions;
    try {
      actions = await fetchActions(view);
    } catch (err) {
      if (!(err instanceof StaleError) && err?.code !== CODES.RequestCancelled) status(`코드 작업을 읽지 못했습니다: ${firstLine(err?.message || err)}`);
      return;
    }
    if (!actions) { status('분석 서버가 준비되지 않았습니다.'); return; }
    if (!actions.length) { status(ide.analyzing() ? NOT_YET : '여기서 할 수 있는 코드 작업이 없습니다.'); return; }
    const host = ide.pickHost();
    const head = view.state.selection.main.head;
    const coords = view.coordsAtPos(head);
    const base = host.getBoundingClientRect();
    const anchor = coords ? { left: Math.min(coords.left - base.left, base.width - 420), top: coords.bottom - base.top + 4 } : null;
    const sorted = [...actions].sort((a, b) => (b.isPreferred ? 1 : 0) - (a.isPreferred ? 1 : 0) || (a.disabled ? 1 : 0) - (b.disabled ? 1 : 0));
    pick(host, {
      title: `코드 작업 ${actions.length}개`,
      placeholder: '이름으로 필터',
      anchor,
      delay: 0,
      source: (query) => (query ? sorted.filter((action) => matchRank(query, action.title) >= 0) : sorted),
      row: (action) => ({
        icon: action.isPreferred ? '★' : KIND_ICON(action.kind),
        title: action.title,
        note: KIND_NAME(action.kind),
        disabled: !!action.disabled,
        tip: action.disabled?.reason ? `할 수 없음: ${action.disabled.reason}` : '',
      }),
      choose: (action) => runAction(view, action, seen),
    });
  }

  /** seen: 목록을 묻기 전의 판(versions()). */
  async function runAction(view, given, seen) {
    const lsp = ide.lsp();
    const tab = ide.tabOf(view);
    if (!lsp || !tab) { status('분석 서버가 준비되지 않았습니다.'); return; }
    if (lsp.version(tab.uri) !== seen?.get(tab.uri)) { status(CHANGED); return; }
    // 코드 액션이 아니라 명령 하나만 온 것(Command)
    if (typeof given.command === 'string') { runCommand(view, given, seen); return; }
    let action = given;
    if (!action.edit && caps().codeActionProvider?.resolveProvider) {
      try {
        action = (await lsp.requestFor(tab.uri, 'codeAction/resolve', action, { timeout: 20000 })) || action;
      } catch (err) {
        status(err instanceof StaleError ? CHANGED : `코드 작업을 준비하지 못했습니다: ${firstLine(err?.message || err)}`);
        return;
      }
    }
    if (action.edit) {
      const result = await applyWorkspaceEdit(action.edit, { title: action.title, seen });
      if (!result.applied) return;
      status(`적용했습니다: ${action.title}`);
    }
    // 방금 넣은 편집으로 판이 올랐으면 앞의 판과 견주지 않는다.
    if (action.command) runCommand(view, action.command, action.edit ? null : seen);
    if (!action.edit && !action.command) status(`적용할 것이 없습니다: ${action.title}`);
  }

  // ───────── 포맷 ─────────

  /** 포맷한다. quiet: 저장할 때(알림 줄이기, 짧게 기다림). 바꿨으면 참. */
  async function format(view, { quiet = false } = {}) {
    const lsp = ide.lsp();
    const tab = ide.tabOf(view);
    if (!lsp || !tab || !lsp.isOpen(tab.uri)) { if (!quiet) status('분석 서버가 준비되지 않았습니다.'); return false; }
    if (tab.readonly) { if (!quiet) status('읽기 전용 파일입니다.'); return false; }
    if (!caps().documentFormattingProvider) { if (!quiet) status('분석 서버가 서식 지정을 지원하지 않습니다.'); return false; }
    if (!(await whenNotComposing(view))) return false;
    let edits;
    // 그 파일이 쓰는 들여쓰기로(jdtls는 이 값을 Eclipse의 포맷 설정보다 앞세운다: 탭으로 들인 파일이 통째로 공백으로 바뀌지 않게).
    const unit = view.state.facet(indentUnit), tabbed = unit[0] === '\t';
    try {
      edits = await lsp.requestFor(tab.uri, 'textDocument/formatting', { textDocument: { uri: tab.uri }, options: { tabSize: tabbed ? view.state.tabSize : unit.length, insertSpaces: !tabbed } }, { timeout: quiet ? 3000 : 15000 });
    } catch (err) {
      if (!quiet) status(err instanceof StaleError ? '서식을 지정하는 사이에 문서가 바뀌었습니다. 다시 시도하세요.' : `서식을 지정하지 못했습니다: ${firstLine(err?.message || err)}`);
      return false;
    }
    // rust-analyzer는 이미 포맷된 파일에도(바꿀 것이 없음), rustfmt가 실패해도(문법 오류 등) null을 준다. 답만으로는 둘을 가를 수
    // 없으므로 그 파일에 오류 진단이 있는지로 가른다. 빈 목록도 바꿀 것이 없다는 뜻으로 같게 본다. 저장할 때 포맷(quiet)은 조용히 지나간다.
    if (!Array.isArray(edits) || !edits.length) {
      if (!quiet) status(ide.errorCount?.(tab) ? '서식을 지정하지 못했습니다(구문 오류가 있는지 확인하세요).' : '서식 지정: 바꿀 것이 없습니다.');
      return false;
    }
    if (view.composing) {
      // 답을 기다리는 사이에 조합을 시작했다: 조합이 끝난 뒤 판이 그대로일 때만 넣는다.
      const version = lsp.version(tab.uri);
      if (!(await whenNotComposing(view)) || lsp.version(tab.uri) !== version || tab.view !== view) return false;
    }
    try {
      view.dispatch({ changes: editsToChanges(view.state.doc, edits), userEvent: 'input.format' });
    } catch (err) {
      if (!quiet) status(String(err?.message || err));
      return false;
    }
    if (!quiet) status('서식을 지정했습니다.');
    return true;
  }

  /** 저장하기 전에(저장할 때 포맷을 켰을 때): Rust 파일이고 조합 중이 아니면 포맷한다. */
  async function beforeSave(tab) {
    if (!ide.options.formatOnSave || !tab.view || tab.readonly || tab.view.composing) return;
    const lsp = ide.lsp();
    if (!lsp?.isOpen(tab.uri)) return;
    await format(tab.view, { quiet: true }).catch(() => false);
  }

  // ───────── 매크로 펼쳐 보기 ─────────

  async function expandMacro(view) {
    const lsp = ide.lsp();
    const tab = ide.tabOf(view);
    if (!lsp || !tab || !lsp.isOpen(tab.uri)) { status('분석 서버가 준비되지 않았습니다.'); return; }
    let result;
    try {
      result = await lsp.requestFor(tab.uri, 'rust-analyzer/expandMacro', { textDocument: { uri: tab.uri }, position: toPosition(view.state.doc, view.state.selection.main.head) }, { timeout: 20000 });
    } catch (err) {
      if (!(err instanceof StaleError)) status(`매크로를 펼치지 못했습니다: ${firstLine(err?.message || err)}`);
      return;
    }
    if (!result || typeof result.expansion !== 'string') { status('커서가 매크로 호출 위에 있지 않습니다.'); return; }
    macroInfo = { name: String(result.name || '매크로'), from: `${ide.nameOf(tab.path)}:${view.state.doc.lineAt(view.state.selection.main.head).number}` };
    const text = result.expansion.replace(/\r\n?/g, '\n').replace(/^\n+/, '');
    macroView?.destroy();
    macroView = new EditorView({ state: createState({ text, path: 'expansion.rs', readOnly: true }) });
    ide.showPane('macro');
  }

  function renderMacro(node) {
    const make = ide.make;
    if (!macroView) { node.replaceChildren(make('div', 'rust-prob-none', '매크로 호출 위에서 편집기 메뉴의 [매크로 펼쳐 보기]를 누르면 펼친 코드가 여기에 표시됩니다.')); return; }
    const head = make('div', 'rust-ref-head');
    head.append(make('b', '', `펼친 매크로: ${macroInfo.name}`), make('span', 'rust-dim', macroInfo.from));
    const box = make('div', 'rust-macro');
    box.append(macroView.dom);
    node.replaceChildren(head, box);
    macroView.requestMeasure();
  }
  // [매크로] 탭은 매크로를 펼친 적이 있을 때만 보인다.
  ide.addPane('macro', { label: () => '매크로', render: renderMacro, shown: () => !!macroView });

  // ───────── 편집기 확장 ─────────

  /** 커서가 멈추면 코드 액션이 있는지 묻고, 있으면 그 줄에 💡을 보인다. */
  function bulbPlugin(tab) {
    return ViewPlugin.fromClass(class {
      constructor(view) { this.view = view; this.timer = 0; this.controller = null; }
      update(update) {
        if (!update.selectionSet && !update.docChanged && !update.focusChanged) return;
        this.schedule();
      }
      schedule() {
        clearTimeout(this.timer);
        this.controller?.abort();
        this.timer = setTimeout(() => this.ask(), BULB_DELAY);
      }
      async ask() {
        const view = this.view;
        if (!ide.isActive(tab) || !view.hasFocus || view.composing || tab.readonly || !ide.lsp()) { this.set(-1); return; }
        this.controller = new AbortController();
        const line = view.state.doc.lineAt(view.state.selection.main.head).number;
        let actions = null;
        try {
          actions = await fetchActions(view, { auto: true, signal: this.controller.signal });
        } catch { actions = null; }
        if (this.view !== view || !tab.view) return;
        const now = view.state.doc.lineAt(view.state.selection.main.head).number;
        this.set(actions?.some((action) => !action.disabled) && now === line ? line : -1);
      }
      set(line) {
        if (this.view.state.field(bulbField) === line) return;
        // 조합 중에는 표시를 바꾸지 않는다(다음 번에 다시 묻는다).
        if (this.view.composing) return;
        this.view.dispatch({ effects: setBulb.of(line) });
      }
      destroy() { clearTimeout(this.timer); this.controller?.abort(); }
    });
  }

  function extensions(tab) {
    const marker = new BulbMarker();
    return [
      bulbField,
      bulbPlugin(tab),
      gutter({
        class: 'rust-bulb-gutter',
        markers: (view) => {
          const line = view.state.field(bulbField);
          if (line < 1 || line > view.state.doc.lines) return RangeSet.empty;
          return RangeSet.of([marker.range(view.state.doc.line(line).from)]);
        },
        initialSpacer: () => marker,
        domEventHandlers: {
          mousedown(view, block) {
            const line = view.state.field(bulbField);
            if (line < 1 || view.state.doc.lineAt(block.from).number !== line) return false;
            showActions(view);
            return true;
          },
        },
      }),
    ];
  }

  const run = (fn) => (view) => { if (view.composing) return false; fn(view); return true; };
  const keys = [
    { key: 'F2', run: run(rename), preventDefault: true },
    { key: 'Alt-Enter', run: run(showActions), preventDefault: true },
    { key: 'Shift-Alt-f', run: run((view) => format(view)), preventDefault: true },
  ];

  function menu(view) {
    const tab = ide.tabOf(view);
    const items = [{ label: '코드 작업…  (Alt+Enter)', action: () => showActions(view) }];
    if (!tab?.readonly) items.push({ label: '이름 바꾸기…  (F2)', action: () => rename(view) }, { label: '서식 지정  (Shift+Alt+F)', action: () => format(view) });
    if (ide.features?.macro !== false) items.push({ label: '매크로 펼쳐 보기', action: () => expandMacro(view) });
    return items;
  }

  return {
    capabilities: EDIT_CAPABILITIES,
    requests: {
      // 서버가 편집을 적용해 달라고 한다(확인을 받는다).
      'workspace/applyEdit': (params) => applyWorkspaceEdit(params?.edit, { title: typeof params?.label === 'string' ? params.label : '분석 서버의 편집' }),
    },
    extensions,
    keys,
    menu,
    applyWorkspaceEdit, rename, showActions, runAction, format, beforeSave, expandMacro, runCommand,
    /** WorkspaceEdit을 적용하는 중(확인 창이 떠 있는 동안 포함)인지. 그동안 F5(실행)는 하지 않는다(rust.js의 runKey). */
    busy: () => applying,
    dispose() { macroView?.destroy(); macroView = null; },
  };
}

const firstLine = (text) => String(text ?? '').split('\n')[0].slice(0, 300);
