// 터미널(xterm.js)의 한글 조합 입력을 타이머 없이 처리하게 바꾼다.
//
// xterm.js는 조합한 글자를 숨은 입력칸(textarea)의 글에서 "조합이 시작된 자리부터 끝난 자리까지"를 잘라 보내는데,
// 그 자리와 보내는 시점을 타이머(setTimeout 0)로 잡는다: 조합 중인 글자가 바뀔 때마다 한 박자 뒤에 끝 자리를 적고,
// 글자가 확정되면 한 박자 뒤에 잘라 보낸다. 글쇠 사이사이에 타이머가 돌 틈이 있으면 맞아떨어지지만, 화면이 바빠서
// (다른 세션의 출력이 쏟아지거나 목록을 다시 그리는 동안) 글쇠 몇 개가 한꺼번에 처리되면 타이머가 그 사이에 끼어들지 못해
// 끝 자리가 예전 값으로 남는다. 그러면 확정된 글자가 빠지거나("가나다" → "가나"), 조합 중인 자모가 먼저 나가거나
// ("한국" → "한ㄱ국"), 앞에 친 글이 다시 나간다. 사용자에게는 "친 글이 잘려 들어가다가 잠시 뒤에는 멀쩡한" 것으로 보인다.
//
// 이 앱의 화면은 WebView2(Chromium)뿐이고, 여기서는 글자가 확정될 때 오는 사건(compositionend)에 확정된 글이 들어 있다.
// 그래서 입력칸의 글을 잘라 내지 않고 그 사건의 글을 그 자리에서 바로 보낸다. 타이머도, 입력칸에 남아 있는 글이나
// 커서 자리도 따지지 않으므로 사건이 몰려 와도 순서대로 한 번씩만 나간다.
//
// xterm.js 안쪽(같이 넣어 둔 판)에 맞춘 것이다. 안쪽 구조가 달라져 있으면 아무것도 바꾸지 않고 false를 돌려준다.

const DEL = '\x7f';

/**
 * 이 터미널의 조합 입력을 타이머 없이 처리하게 한다. 터미널을 화면에 연(term.open) 뒤에 부른다.
 * 바꿨으면 true.
 */
export function steadyComposition(term) {
  const core = term?._core, helper = core?._compositionHelper, input = term?.textarea;
  const view = helper?._compositionView;
  if (!input || !view || helper.steady
    || typeof helper.keydown !== 'function' || typeof helper._finalizeComposition !== 'function'
    || typeof helper.updateCompositionElements !== 'function' || typeof core._inputEvent !== 'function'
    || typeof core.coreService?.triggerDataEvent !== 'function') return false;

  const emit = (data) => { if (data) core.coreService.triggerDataEvent(data, true); };
  // 브라우저가 스스로 붙여넣는 것(Shift+Insert)도 아래 pasteText를 거치게 한다.
  term.element?.addEventListener('paste', (ev) => {
    if (!ev.clipboardData) return;
    ev.preventDefault();
    ev.stopPropagation();
    pasteText(term, ev.clipboardData.getData('text/plain'));
  }, true);
  // 조합이 끝나기 전에 먼저 보낸 글(아래 early). 뒤따르는 확정 사건에서 같은 글을 또 보내지 않는다.
  let sentEarly = null;
  // 마지막으로 누른 글쇠를 입력기가 받았는지(keyCode 229). 조합 없이 입력기가 바로 넣는 글자를 가려내는 데 쓴다.
  let viaIme = false;

  const stop = () => { view.classList.remove('active'); helper._isComposing = false; };

  /**
   * 조합이 끝났다는 사건보다 먼저, 조합 중이던 글자를 지금 보낸다. 입력기를 거치지 않은 글쇠가 조합 중에 왔을 때만 쓴다
   * (이 플랫폼의 입력기는 조합을 끝내는 글쇠 앞에 늘 확정 사건을 먼저 보내므로 평소에는 타지 않는 길이다).
   */
  const early = () => {
    if (!helper._isComposing) return;
    const text = input.value.substring(helper._compositionPosition.start);
    stop();
    sentEarly = text;
    emit(text);
  };

  helper.compositionstart = () => {
    helper._isComposing = true;
    helper._compositionPosition.start = input.value.length;
    helper._dataAlreadySent = '';
    sentEarly = null;
    view.textContent = '';
    view.classList.add('active');
  };
  helper.compositionupdate = (ev) => {
    view.textContent = ev.data;
    helper.updateCompositionElements();
  };
  helper.compositionend = () => {}; // 확정된 글은 아래에서 사건의 글로 보낸다(xterm.js는 이 함수에 사건을 넘기지 않는다).

  // 창 전체가 초점을 잃을 때(Alt+Tab, 다른 프로그램을 누름, 확인 창)는 입력칸을 떠났다는 사건(blur)이 조합 확정보다 먼저 올 수 있다.
  // xterm.js는 그때 입력칸을 비우는데, 조합 중에 비우면 조합이 깨져 확정 사건이 오지 않고 그 음절이 사라진다.
  // 조합 중이면 떠남 처리를 확정 사건 뒤로 미룬다(돌아와 다시 초점을 받으면 미룬 것은 버린다).
  const blur = typeof core._handleTextAreaBlur === 'function' ? core._handleTextAreaBlur.bind(core) : null;
  let blurLater = false;
  if (blur) {
    core._handleTextAreaBlur = () => {
      if (helper._isComposing) { blurLater = true; return; }
      blurLater = false;
      blur();
    };
    input.addEventListener('focus', () => { blurLater = false; });
  }

  input.addEventListener('compositionend', (ev) => {
    stop();
    const data = ev.data || '';
    const before = sentEarly;
    sentEarly = null;
    if (before == null) emit(data);
    else if (data !== before) emit(data.startsWith(before) ? data.slice(before.length) : data);
    if (blurLater) {
      blurLater = false;
      if (document.activeElement !== input || !document.hasFocus()) blur();
    }
  });
  helper._finalizeComposition = () => early();
  helper.keydown = (ev) => {
    if (ev.keyCode === 229) { viaIme = true; return false; }
    viaIme = false;
    if (helper._isComposing) {
      if (ev.keyCode === 16 || ev.keyCode === 17 || ev.keyCode === 18) return false; // Shift·Ctrl·Alt만 누른 것
      early();
    }
    return true;
  };

  // 입력기가 조합 없이 바로 넣는 글자(전각 문자, 후보 창에서 고른 글자 등): xterm.js는 글쇠를 누르고 있는 동안의 것은
  // 직접 보내지 않고 입력칸이 바뀌었는지를 한 박자 뒤에 견줘서 보냈다. 넣었다는 사건이 올 때 그 글을 바로 보낸다.
  const inputEvent = core._inputEvent.bind(core);
  core._inputEvent = (ev) => {
    const handled = inputEvent(ev);
    if (!handled && viaIme && !helper._isComposing && !core._keyPressHandled) {
      if (ev.inputType === 'insertText') emit(ev.data);
      else if (typeof ev.inputType === 'string' && ev.inputType.startsWith('delete')) emit(DEL);
    }
    return handled;
  };

  helper.steady = true;
  return true;
}

/**
 * 앱이 직접 만드는 신호(Shift+Enter의 줄바꿈, 붙여넣기)를 보내기 전에 부른다: 조합 중이던 글자가 있으면 그 글자부터 나가게 한다.
 * 바꿔 둔 터미널에서는 확정된 글자가 이미 나가 있으므로 조합이 아직 끝나지 않은 드문 경우에만 할 일이 있다.
 */
export function settleComposition(term) {
  const helper = term?._core?._compositionHelper;
  if (typeof helper?._finalizeComposition !== 'function') return false;
  if (helper._isComposing || helper._isSendingComposition) helper._finalizeComposition(false);
  return true;
}

/**
 * 터미널에 글을 붙여넣는다. 한글을 조합하는 중이면 xterm.js의 붙여넣기(입력칸을 비운다)를 쓰지 않고 같은 가공만 해서 보낸다:
 * 조합 중에 입력칸을 비우면 조합이 깨진다(클립보드를 읽는 사이에 사용자가 한글을 치기 시작한 경우).
 *
 * 붙인 글의 앞뒤를 표시로 감싸는 프로그램(bash·Claude Code 등)에는 글 속의 ESC를 보이는 글자로 바꿔 보낸다: 글에 끝 표시(ESC[201~)가
 * 숨어 있으면 거기서 붙여넣기가 끝난 것으로 읽혀, 뒤의 글이 친 것처럼 바로 실행된다.
 */
export function pasteText(term, text) {
  const core = term?._core;
  const composing = core?._compositionHelper?._isComposing;
  const bracketed = !!term?.modes?.bracketedPasteMode && term.options?.ignoreBracketedPasteMode !== true;
  if (bracketed) text = String(text ?? '').replaceAll('\x1b', '\u241b');
  if (!composing || typeof core?.coreService?.triggerDataEvent !== 'function') return term.paste(text);
  let data = String(text ?? '').replace(/\r?\n/g, '\r');
  if (bracketed) data = `\x1b[200~${data}\x1b[201~`;
  core.coreService.triggerDataEvent(data, true);
}

/** 터미널의 숨은 입력칸(xterm.js가 키 입력을 받는 textarea)을 비운다. 글자를 조합하는 중에는 건드리지 않는다. */
export function clearHiddenInput(term) {
  const input = term?.textarea;
  const helper = term?._core?._compositionHelper;
  if (!input || !input.value || helper?._isComposing || helper?._isSendingComposition) return;
  input.value = '';
}
