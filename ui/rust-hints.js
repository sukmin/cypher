// Rust 프로젝트의 보기 기능: 호버(타입·문서), 같은 이름 강조(documentHighlight), 인레이 힌트(타입·인자 이름), 실행 가능한 것(▶, experimental/runnables).
//
// CPU를 아끼는 규칙:
// - 커서가 움직일 때마다 묻는 것(같은 이름 강조)은 잠시 멈췄을 때 한 번만 묻고, 낡은 요청은 $/cancelRequest로 취소한다.
// - 인레이 힌트는 화면에 그리는 범위(viewport)만 묻고, 글을 치는 동안에는 미룬다. 켜고 끌 수 있다.
// - 실행 가능한 것은 파일을 볼 때·저장할 때·글을 고치고 한참 쉰 뒤에만 묻는다.
// - 가려진 항목·보이지 않는 탭은 아무것도 묻지 않는다(ide.isActive). 주기 타이머는 없다.
// 한글 조합 중에는 장식(강조·힌트·▶)을 바꾸지 않고, 조합이 끝난 뒤에 넣는다.

import { EditorView, StateField, StateEffect, Decoration, WidgetType, ViewPlugin, hoverTooltip, gutter, GutterMarker, RangeSet } from './vendor/codemirror/cm.js';
import { toOffset, toPosition, StaleError, uriToPath } from './rust-lsp.js';
import { renderMarkdown, markupText } from './rust-markdown.js';

const HOVER_DELAY = 350;
const HIGHLIGHT_DELAY = 250;
const HINT_DELAY = 250;            // 스크롤·탭을 본 뒤
const HINT_TYPING_DELAY = 900;     // 글을 고친 뒤(치는 동안은 미룬다)
const RUNNABLE_DELAY = 1500;

export const HINT_CAPABILITIES = {
  textDocument: {
    hover: { dynamicRegistration: false, contentFormat: ['markdown', 'plaintext'] },
    documentHighlight: { dynamicRegistration: false },
    inlayHint: { dynamicRegistration: false },
  },
  workspace: {
    // 서버가 "힌트를 다시 그려 달라"고 하면 보이는 탭의 힌트를 다시 묻는다.
    inlayHint: { refreshSupport: true },
  },
  // rust-analyzer의 확장: experimental/runnables(fn main·#[test] 위의 ▶)
  experimental: { runnables: { kinds: ['cargo'] } },
};

/** 실행 가능한 것의 이름(rust-analyzer의 label: "run x", "test a::b", "test-mod m", "doctest …", "bench …"). 프로필이 만든 것(Java)은 title을 그대로. */
export function runnableTitle(runnable) {
  if (typeof runnable?.title === 'string') return runnable.title;
  const label = String(runnable?.label || '');
  const m = /^(run|test-mod|test|doctest|bench|cargo)\s+(.*)$/.exec(label);
  if (!m) return label;
  const name = { run: '실행', 'test-mod': '모듈 테스트', test: '테스트', doctest: '문서 테스트', bench: '벤치마크', cargo: 'cargo' }[m[1]];
  return `${name}: ${m[2]}`;
}

/** 실행 가능한 것을 명령 글로(보이기용). 프로필이 만든 것(Java)은 command를 그대로. */
export function runnableCommand(runnable) {
  if (typeof runnable?.command === 'string') return runnable.command;
  const args = runnable?.args || {};
  const cargo = Array.isArray(args.cargoArgs) ? args.cargoArgs : [];
  const extra = Array.isArray(args.executableArgs) && args.executableArgs.length ? ['--', ...args.executableArgs] : [];
  return ['cargo', ...cargo, ...extra].map(String).join(' ');
}

// ───────── 같은 이름 강조 ─────────

const setHighlights = StateEffect.define();
const HL_CLASS = { 1: 'rust-hl-text', 2: 'rust-hl-read', 3: 'rust-hl-write' };
const highlightField = StateField.define({
  create: () => Decoration.none,
  update(marks, tr) {
    marks = marks.map(tr.changes);
    for (const effect of tr.effects) if (effect.is(setHighlights)) marks = effect.value;
    return marks;
  },
  provide: (field) => EditorView.decorations.from(field),
});

// ───────── 인레이 힌트 ─────────

class HintWidget extends WidgetType {
  constructor(text, kind, left, right, tip) { super(); this.text = text; this.kind = kind; this.left = left; this.right = right; this.tip = tip; }
  eq(other) { return other.text === this.text && other.kind === this.kind && other.left === this.left && other.right === this.right; }
  toDOM() {
    const node = document.createElement('span');
    node.className = `rust-inlay${this.kind === 2 ? ' param' : this.kind === 1 ? ' type' : ''}${this.left ? ' pad-l' : ''}${this.right ? ' pad-r' : ''}`;
    node.textContent = this.text;
    if (this.tip) node.title = this.tip;
    return node;
  }
  ignoreEvent() { return false; }
}
const setHints = StateEffect.define();
const hintField = StateField.define({
  create: () => Decoration.none,
  update(marks, tr) {
    marks = marks.map(tr.changes);
    for (const effect of tr.effects) if (effect.is(setHints)) marks = effect.value;
    return marks;
  },
  provide: (field) => EditorView.decorations.from(field),
});

// ───────── 실행 가능한 것(▶) ─────────

const setRunnables = StateEffect.define();
class RunMarker extends GutterMarker {
  constructor(list) { super(); this.list = list; }
  eq(other) { return other.list.length === this.list.length && other.list.every((r, i) => r.label === this.list[i].label); }
  toDOM() {
    const node = document.createElement('span');
    node.className = 'rust-run';
    node.textContent = '▶';
    node.title = this.list.map((runnable) => `${runnableTitle(runnable)}\n  ${runnableCommand(runnable)}`).join('\n');
    return node;
  }
}
const runField = StateField.define({
  create: () => RangeSet.empty,
  update(markers, tr) {
    markers = markers.map(tr.changes);
    for (const effect of tr.effects) if (effect.is(setRunnables)) markers = effect.value;
    return markers;
  },
});

/**
 * 보기 기능을 만든다. ide: rust.js가 준 창구.
 */
export function createHints(ide) {
  const caps = () => ide.lsp()?.serverCapabilities || {};
  const plugins = new Map(); // tab → 그 편집기의 HintPlugin(다시 그려 달라는 요청을 받을 때 쓴다)

  /** 호버: 마우스를 올린 곳의 타입·문서. */
  function hover(tab) {
    let controller = null;
    return hoverTooltip(async (view, pos) => {
      const lsp = ide.lsp();
      if (!lsp || !caps().hoverProvider || !lsp.isOpen(tab.uri) || !ide.isActive(tab) || view.composing) return null;
      controller?.abort();
      controller = new AbortController();
      let result;
      try {
        result = await lsp.requestFor(tab.uri, 'textDocument/hover', { textDocument: { uri: tab.uri }, position: toPosition(view.state.doc, pos) }, { signal: controller.signal, timeout: 8000 });
      } catch {
        return null;
      }
      const text = markupText(result?.contents).trim();
      if (!text) return null;
      const doc = view.state.doc;
      let from = pos, to = pos;
      if (result.range?.start) { from = toOffset(doc, result.range.start); to = toOffset(doc, result.range.end); }
      else { const word = view.state.wordAt(pos); if (word) ({ from, to } = word); }
      return {
        pos: from, end: Math.max(from, to), above: true,
        create: () => {
          const dom = document.createElement('div');
          dom.className = 'rust-hover';
          dom.append(renderMarkdown(text, { onLink: (url) => ide.linkOpen(url), lang: ide.language || 'rust' }));
          return { dom };
        },
      };
    }, { hoverTime: HOVER_DELAY });
  }

  /** 같은 이름 강조와 인레이 힌트와 ▶를 맡는 편집기 플러그인. */
  function plugin(tab) {
    return ViewPlugin.fromClass(class {
      constructor(view) {
        this.view = view;
        this.hlTimer = 0; this.hlController = null;
        this.hintTimer = 0; this.hintController = null; this.hintPending = null; this.hintsFor = null;
        this.runTimer = 0; this.runController = null; this.runPending = null; this.runsFor = null;
        plugins.set(tab, this);
        this.wake();
      }
      update(update) {
        if (update.docChanged) {
          // 글을 고치는 중: 힌트·▶는 한참 쉰 뒤에 다시 묻는다.
          this.hintsFor = null;
          this.runsFor = null;
          this.scheduleHints(HINT_TYPING_DELAY);
          this.scheduleRunnables(RUNNABLE_DELAY);
        } else if (update.viewportChanged) {
          this.scheduleHints(HINT_DELAY);
        }
        if (update.selectionSet || update.docChanged) this.scheduleHighlight();
        // 조합이 끝나면 미뤄 둔 장식을 넣는다.
        if (!update.view.composing && (this.hintPending || this.runPending)) setTimeout(() => this.flush(), 0);
      }
      /** 탭이 보이거나 서버가 준비됐을 때: 필요한 것을 묻는다. */
      wake() {
        this.scheduleHints(HINT_DELAY);
        if (!this.runsFor) this.scheduleRunnables(200);
      }
      // ── 같은 이름 강조 ──
      scheduleHighlight() {
        clearTimeout(this.hlTimer);
        this.hlController?.abort();
        const view = this.view;
        // 커서가 이름 위가 아니면 곧 지운다(서버에 묻지 않는다). update() 안에서 부르므로 dispatch는 다음 차례로 미룬다
        // (갱신 중에 dispatch하면 CodeMirror가 오류를 내고 이 플러그인을 꺼 버린다).
        if (!view.state.wordAt(view.state.selection.main.head)) { this.hlTimer = setTimeout(() => this.clearHighlight(), 0); return; }
        this.hlTimer = setTimeout(() => this.highlight(), HIGHLIGHT_DELAY);
      }
      clearHighlight() {
        if (this.view.state.field(highlightField).size && !this.view.composing) this.view.dispatch({ effects: setHighlights.of(Decoration.none) });
      }
      async highlight() {
        const view = this.view;
        const lsp = ide.lsp();
        if (!lsp || !caps().documentHighlightProvider || !lsp.isOpen(tab.uri) || !ide.isActive(tab)) return;
        if (view.composing) { this.scheduleHighlight(); return; }
        this.hlController = new AbortController();
        const head = view.state.selection.main.head;
        let result;
        try {
          result = await lsp.requestFor(tab.uri, 'textDocument/documentHighlight', { textDocument: { uri: tab.uri }, position: toPosition(view.state.doc, head) }, { signal: this.hlController.signal, timeout: 5000 });
        } catch { return; }
        if (view.composing || !tab.view) return;
        const doc = view.state.doc;
        const marks = [];
        for (const item of Array.isArray(result) ? result : []) {
          if (!item?.range) continue;
          const from = toOffset(doc, item.range.start), to = toOffset(doc, item.range.end);
          if (to > from) marks.push(Decoration.mark({ class: HL_CLASS[item.kind] || HL_CLASS[1] }).range(from, to));
        }
        // 자기 혼자만 있으면 강조하지 않는다(소음).
        view.dispatch({ effects: setHighlights.of(marks.length > 1 ? Decoration.set(marks, true) : Decoration.none) });
      }
      // ── 인레이 힌트 ──
      scheduleHints(delay) {
        clearTimeout(this.hintTimer);
        this.hintTimer = setTimeout(() => this.hints(), delay);
      }
      async hints() {
        const view = this.view;
        const lsp = ide.lsp();
        if (!ide.options.inlayHints) { this.clearHints(); return; }
        if (!lsp || !caps().inlayHintProvider || !lsp.isOpen(tab.uri) || !ide.isActive(tab)) return;
        if (view.composing) { this.scheduleHints(HINT_TYPING_DELAY); return; }
        const doc = view.state.doc;
        const { from, to } = view.viewport;
        const key = `${lsp.version(tab.uri)}:${from}:${to}`;
        if (this.hintsFor === key) return;
        this.hintController?.abort();
        this.hintController = new AbortController();
        let result;
        try {
          result = await lsp.requestFor(tab.uri, 'textDocument/inlayHint', {
            textDocument: { uri: tab.uri },
            range: { start: toPosition(doc, doc.lineAt(from).from), end: toPosition(doc, doc.lineAt(to).to) },
          }, { signal: this.hintController.signal, timeout: 10000 });
        } catch { return; }
        if (!tab.view) return;
        this.hintsFor = key;
        this.hintPending = Array.isArray(result) ? result : [];
        this.hintsEmpty = !this.hintPending.length;
        this.flush();
      }
      clearHints() {
        this.hintPending = null;
        this.hintsFor = null;
        if (this.view.state.field(hintField).size) {
          if (this.view.composing) { this.hintPending = []; return; }
          this.view.dispatch({ effects: setHints.of(Decoration.none) });
        }
      }
      // ── 실행 가능한 것 ──
      scheduleRunnables(delay) {
        clearTimeout(this.runTimer);
        this.runTimer = setTimeout(() => this.runnables(), delay);
      }
      async runnables() {
        // 실행 가능한 것(▶)은 rust-analyzer의 확장이다: 그것을 주지 않는 서버에는 묻지 않는다. 프로필이 따로 찾는 길(ide.runnables:
        // Java는 documentSymbol과 본문의 주석 표시로 main·@Test를 찾는다)이 있으면 그것을 쓴다.
        if (ide.features?.runnables === false) return;
        const lsp = ide.lsp();
        if (!lsp || !lsp.isOpen(tab.uri) || !ide.isActive(tab) || tab.readonly) return;
        const version = lsp.version(tab.uri);
        if (this.runsFor === version) return;
        this.runController?.abort();
        this.runController = new AbortController();
        let result;
        try {
          result = ide.runnables
            ? await ide.runnables(lsp, tab, this.view, { signal: this.runController.signal })
            : await lsp.requestFor(tab.uri, 'experimental/runnables', { textDocument: { uri: tab.uri }, position: null }, { signal: this.runController.signal, timeout: 15000 });
        } catch { return; }
        if (!tab.view) return;
        this.runsFor = version;
        this.runPending = (Array.isArray(result) ? result : []).filter((runnable) => runnable && typeof runnable.label === 'string' && runnable.location?.targetUri
          && ide.lower(uriToPath(runnable.location.targetUri) || '') === tab.key);
        this.runsEmpty = !this.runPending.length;
        this.flush();
      }
      /** 받아 둔 힌트·▶를 그린다(조합 중이면 미룬다). */
      flush() {
        const view = this.view;
        if (view.composing || !tab.view) return;
        const effects = [];
        const doc = view.state.doc;
        if (this.hintPending) {
          const marks = [];
          for (const hint of this.hintPending) {
            if (!hint?.position) continue;
            const text = typeof hint.label === 'string' ? hint.label : Array.isArray(hint.label) ? hint.label.map((part) => String(part?.value ?? '')).join('') : '';
            if (!text) continue;
            const at = toOffset(doc, hint.position);
            const tip = typeof hint.tooltip === 'string' ? hint.tooltip : typeof hint.tooltip?.value === 'string' ? hint.tooltip.value : '';
            // 인자 이름은 커서 앞(그 자리에서 치면 힌트 뒤에 들어간다), 타입은 커서 뒤.
            marks.push(Decoration.widget({ widget: new HintWidget(text.slice(0, 120), hint.kind, !!hint.paddingLeft, !!hint.paddingRight, tip.slice(0, 2000)), side: hint.kind === 2 ? -1 : 1 }).range(at));
          }
          this.hintPending = null;
          effects.push(setHints.of(ide.options.inlayHints ? Decoration.set(marks, true) : Decoration.none));
        }
        if (this.runPending) {
          const byLine = new Map();
          for (const runnable of this.runPending) {
            const range = runnable.location.targetSelectionRange || runnable.location.targetRange;
            if (!range?.start) continue;
            const line = doc.lineAt(toOffset(doc, range.start)).from;
            if (!byLine.has(line)) byLine.set(line, []);
            byLine.get(line).push(runnable);
          }
          this.runPending = null;
          const markers = [...byLine.entries()].sort((a, b) => a[0] - b[0]).map(([line, list]) => new RunMarker(list).range(line));
          effects.push(setRunnables.of(RangeSet.of(markers)));
        }
        if (effects.length) view.dispatch({ effects });
      }
      destroy() {
        for (const timer of [this.hlTimer, this.hintTimer, this.runTimer]) clearTimeout(timer);
        this.hlController?.abort();
        this.hintController?.abort();
        this.runController?.abort();
        if (plugins.get(tab) === this) plugins.delete(tab);
      }
    });
  }

  /** ▶를 눌렀다: 그 줄의 실행 가능한 것이 하나면 바로, 여럿이면 메뉴로 고른다. 실행은 ide.onRun(3단계가 붙인다). */
  function runFrom(view, marker, ev) {
    const list = marker.list;
    const go = (runnable) => ide.run(runnable);
    if (list.length === 1) { go(list[0]); return; }
    ide.showMenu(ev, list.map((runnable) => ({ label: runnableTitle(runnable), action: () => go(runnable) })));
  }

  function extensions(tab) {
    return [
      hover(tab),
      highlightField,
      hintField,
      runField,
      plugin(tab),
      gutter({
        class: 'rust-run-gutter',
        markers: (view) => view.state.field(runField),
        initialSpacer: () => new RunMarker([]),
        domEventHandlers: {
          mousedown(view, block, ev) {
            let found = null;
            view.state.field(runField).between(block.from, block.from, (from, _to, marker) => { if (from === block.from) found = marker; });
            if (!found) return false;
            runFrom(view, found, ev);
            return true;
          },
        },
      }),
    ];
  }

  /** 서버가 힌트를 다시 그려 달라고 했다: 지금 보이는 탭만 다시 묻는다. */
  function refreshHints() {
    for (const [tab, each] of plugins) {
      each.hintsFor = null;
      if (ide.isActive(tab)) each.scheduleHints(HINT_DELAY);
    }
    return null;
  }

  return {
    capabilities: HINT_CAPABILITIES,
    requests: { 'workspace/inlayHint/refresh': refreshHints },
    extensions,
    /** 탭이 보이게 됐다·서버가 준비됐다: 그 탭이 필요한 것을 묻는다. */
    wake(tab) { plugins.get(tab)?.wake(); },
    /** 저장했다: ▶를 다시 묻는다(시험 함수를 더했을 수 있다). */
    saved(tab) { const each = plugins.get(tab); if (each) { each.runsFor = null; each.scheduleRunnables(300); } },
    /** 인레이 힌트를 켜고 껐다. */
    hintsToggled() {
      for (const [tab, each] of plugins) {
        if (!ide.options.inlayHints) each.clearHints();
        else { each.hintsFor = null; if (ide.isActive(tab)) each.scheduleHints(0); }
      }
    },
    /**
     * 서버가 일을 마쳤다(인덱싱·검사가 끝나 조용해짐): 인덱싱 중에 받은 빈 답을 버리고 지금 탭만 다시 묻는다.
     * (인덱싱 중에는 서버가 힌트·▶를 빈 목록으로 답하기도 한다.)
     */
    settled() {
      for (const [tab, each] of plugins) {
        // 빈 답을 받았던 것만 다시 묻는다(내용이 있던 답은 글이 바뀔 때 이미 다시 묻는다).
        if (!each.hintsEmpty && !each.runsEmpty) continue;
        if (each.hintsEmpty) each.hintsFor = null;
        if (each.runsEmpty) each.runsFor = null;
        if (ide.isActive(tab)) each.wake();
      }
    },
    /** 서버가 내려갔다: 강조·힌트·▶를 지운다. */
    serverGone() {
      for (const [, each] of plugins) {
        each.hintsFor = null;
        each.runsFor = null;
        each.hintPending = [];
        each.runPending = [];
        each.flush();
        each.clearHighlight();
      }
    },
    /** 시험·확인용: 그 탭에 그린 힌트·▶의 수. */
    debug(tab) {
      const view = tab?.view;
      if (!view) return null;
      return { hints: view.state.field(hintField).size, runnables: view.state.field(runField).size, highlights: view.state.field(highlightField).size };
    },
  };
}
