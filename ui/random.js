// 난수·토큰 항목: 비밀번호, 토큰(Hex·Base64), UUID·ULID, 범위 안의 정수를 만들어 복사한다. 만드는 계산은 random-gen.js.
//
// - 만든 값은 이 화면의 메모리에만 있다. 배치 기억·템플릿·닫은 항목·삭제 기록에는 설정만 들어가고, Claude 세션에도 알리지 않는다.
// - 비밀번호와 토큰을 버튼으로 복사하면 Windows의 클립보드 기록과 클라우드 동기화에 남기지 않는다(clipboard_write_secret).

import { LIMITS, cleanOptions, generate } from './random-gen.js';

let api = null; // { invoke, make, setStatus }
export function initRandom(given) { api = given; }

const MODE_NAMES = { password: '비밀번호', token: '토큰', id: 'UUID·ULID', number: '숫자' };
const SECRET_MODES = new Set(['password', 'token']);
const count = (n) => n.toLocaleString('ko-KR');

/** 만든 것에 대한 한 줄: 개수와 추측하기 어려운 정도(또는 뽑은 범위). */
function noteOf(options, made) {
  const parts = [`${count(made.values.length)}개`];
  if (options.mode === 'number') parts.push(`정수 ${count(made.size)}개 중에서`);
  else if (options.mode === 'id') { if (options.id.kind !== 'uuid4') parts.push('생성 시각 포함'); }
  else {
    const bits = Math.floor(made.bits);
    parts.push(`${bits}비트 ${bits < 50 ? '(약함)' : bits < 80 ? '(보통)' : '(강함)'}`);
  }
  return parts.join(' · ');
}

/**
 * 난수·토큰 항목의 화면을 host 안에 만든다. saved: 적어 둔 설정(random-gen.js의 defaults 모양).
 * 새로 만든 항목은 바로 한 번 만들어 보여 주고, 되살린 항목은 사용자가 [생성]을 누를 때까지 비워 둔다.
 */
export function createRandom(item, host, saved = {}, onChange = () => {}) {
  const { invoke, make, setStatus } = api;
  const options = cleanOptions(saved);
  const results = new Map(); // 종류 → { values, note }
  let fields = [];           // 지금 보이는 숫자 칸들 { input, name, low, high }

  const button = (label, tip, action, className = '') => {
    const b = make('button', className, label);
    b.title = tip;
    b.onclick = action;
    return b;
  };
  const setOn = (b, on) => { b.classList.toggle('on', on); b.setAttribute('aria-pressed', String(on)); };

  // ── 설정 칸 ──

  const valid = ({ input, low, high }) => /^\d+$/.test(input.value) && Number(input.value) >= low && Number(input.value) <= high;

  /** `low`~`high`의 정수 칸. 범위를 벗어난 값은 바꾸지 않고 두었다가 [생성]을 누르면 알린다. */
  function numberField(name, low, high, target, key) {
    const input = make('input', 'rnd-number');
    Object.assign(input, { type: 'number', min: low, max: high, step: 1, value: target[key], autocomplete: 'off' });
    const field = { input, name, low, high };
    input.oninput = () => { if (valid(field)) { target[key] = Number(input.value); onChange(); } };
    const label = make('label', 'rnd-field', name);
    label.append(input);
    return { ...field, label };
  }

  function textField(name, target, key, className, max) {
    const input = make('input', className);
    Object.assign(input, { value: target[key], maxLength: max, spellcheck: false, autocomplete: 'off' });
    input.oninput = () => { target[key] = input.value; onChange(); };
    const label = make('label', 'rnd-field', name);
    label.append(input);
    return { input, label };
  }

  function check(name, tip, target, key, after = () => {}) {
    const input = make('input');
    Object.assign(input, { type: 'checkbox', checked: target[key] });
    input.onchange = () => { target[key] = input.checked; after(); onChange(); };
    const label = make('label', 'rnd-check');
    label.title = tip;
    label.append(input, name);
    return { input, label };
  }

  /** 여럿 가운데 하나를 고르는 버튼 묶음. `names`: [[값, 이름, 툴팁]…] */
  function picks(names, target, key, after = () => {}) {
    const group = make('span', 'rnd-picks');
    const paint = () => { for (const [index, [value]] of names.entries()) setOn(group.children[index], target[key] === value); };
    group.append(...names.map(([value, name, tip]) => button(name, tip, () => { target[key] = value; paint(); after(); onChange(); })));
    paint();
    return group;
  }

  const forms = {
    password() {
      const o = options.password;
      const length = numberField('길이', 1, LIMITS.length, o, 'length');
      const symbols = textField('', o, 'symbols', 'rnd-symbols', LIMITS.symbols);
      symbols.input.title = '사용할 기호';
      symbols.input.setAttribute('aria-label', '사용할 기호');
      const sync = () => { symbols.input.disabled = !o.symbol; };
      sync();
      return { fields: [length], nodes: [
        length.label, check('소문자', '', o, 'lower').label, check('대문자', '', o, 'upper').label, check('숫자', '', o, 'digit').label,
        check('기호', '', o, 'symbol', sync).label, symbols.label,
        check('헷갈리는 글자 제외', '0 O o 1 l I | 제외', o, 'clear').label,
      ] };
    },
    token() {
      const bytes = numberField('바이트', 1, LIMITS.bytes, options.token, 'bytes');
      return { fields: [bytes], nodes: [bytes.label, picks([
        ['hex', 'Hex', '0~9, a~f'], ['base64', 'Base64', ''], ['base64url', 'Base64URL', 'URL에 쓸 수 있는 글자만 사용'],
      ], options.token, 'format')] };
    },
    id() {
      const o = options.id;
      const upper = check('대문자', '', o, 'upper'), plain = check('하이픈 제외', '', o, 'plain');
      const sync = () => { for (const each of [upper, plain]) each.input.disabled = o.kind === 'ulid'; };
      sync();
      return { fields: [], nodes: [picks([
        ['uuid4', 'UUID v4', '모두 난수'], ['uuid7', 'UUID v7', '생성 시각 순으로 정렬됨'], ['ulid', 'ULID', '생성 시각 순으로 정렬됨'],
      ], o, 'kind', sync), upper.label, plain.label] };
    },
    number() {
      const o = options.number;
      return { fields: [], nodes: [
        textField('최솟값', o, 'min', 'rnd-bound', LIMITS.digits + 12).label, textField('최댓값', o, 'max', 'rnd-bound', LIMITS.digits + 12).label,
        check('중복 없이', '', o, 'unique').label, check('오름차순 정렬', '', o, 'sort').label,
      ] };
    },
  };

  // ── 화면 ──

  const modeButtons = Object.entries(MODE_NAMES).map(([mode, name]) => [mode, button(name, '', () => openMode(mode))]);
  const $modes = make('div', 'doc-bar rnd-modes');
  $modes.append(...modeButtons.map(([, b]) => b));
  const $form = make('div', 'doc-bar rnd-form');
  const $count = numberField('개수', 1, LIMITS.count, options, 'count');
  const $all = button('모두 복사', '', () => copy(results.get(options.mode)?.values || []));
  const $note = make('span', 'rnd-note');
  $note.setAttribute('role', 'status');
  const $actions = make('div', 'doc-bar rnd-actions');
  $actions.append($count.label, button('생성', 'Enter', () => run(), 'rnd-run'), $all, $note);
  const $list = make('div', 'rnd-list');
  $list.tabIndex = 0;
  const root = make('div', 'doc random');
  root.append($modes, $form, $actions, $list);
  host.append(root);

  // 칸에서 Enter를 누르면 만든다. 한글을 조합하는 중의 Enter와 누르고 있어 되풀이된 Enter는 넘긴다.
  root.addEventListener('keydown', (ev) => {
    if (ev.key !== 'Enter' || ev.target.tagName !== 'INPUT' || ev.isComposing || ev.repeat || ev.ctrlKey || ev.altKey) return;
    ev.preventDefault();
    run();
  });

  function copy(values) {
    if (!values.length) return;
    const secret = SECRET_MODES.has(options.mode);
    invoke(secret ? 'clipboard_write_secret' : 'clipboard_write', { text: values.join('\n') })
      .then(() => setStatus(`${values.length > 1 ? `${count(values.length)}개를 ` : ''}복사했습니다.${secret ? ' 클립보드 기록에는 남기지 않습니다.' : ''}`))
      .catch((err) => setStatus(String(err)));
  }

  function draw(problem = '') {
    const made = results.get(options.mode);
    $note.textContent = problem || made?.note || '';
    $note.classList.toggle('fail', !!problem);
    $all.disabled = !made;
    $list.replaceChildren(...(made ? made.values.map((value, index) => {
      const row = make('div', 'rnd-row');
      row.append(make('span', 'rnd-index', String(index + 1)), make('span', 'rnd-value', value), button('복사', '', () => copy([value])));
      return row;
    }) : [make('div', 'rnd-empty', '[생성]을 누르세요. 만든 값은 저장되지 않으니 필요하면 복사해 두세요.')]));
  }

  /** 지금 설정으로 만든다. 설정이 잘못됐으면 까닭만 알리고, 앞서 만든 값은 그대로 둔다. */
  function run() {
    const wrong = [...fields, $count].find((field) => !valid(field));
    if (wrong) {
      draw(`${wrong.name}: ${count(wrong.low)}~${count(wrong.high)}의 정수를 입력하세요.`);
      wrong.input.focus();
      return;
    }
    const made = generate(options);
    if (made.error) { draw(made.error); return; }
    results.set(options.mode, { values: made.values, note: noteOf(options, made) });
    $list.scrollTop = 0;
    draw();
  }

  function showMode() {
    for (const [mode, b] of modeButtons) setOn(b, mode === options.mode);
    const form = forms[options.mode]();
    fields = form.fields;
    $form.replaceChildren(...form.nodes);
  }

  /** 종류를 바꾼다. 앞서 만든 값이 있으면 그것을 다시 보여 주고, 처음이면 바로 만든다. */
  function openMode(mode) {
    if (mode === options.mode) return;
    options.mode = mode;
    showMode();
    if (results.has(mode)) draw(); else run();
    onChange();
  }

  showMode();
  if (saved.mode) draw(); else run();

  return {
    ready: Promise.resolve(),
    // [생성]에 초점을 두지 않는다: 항목을 연 뒤 무심코 누른 Enter·Space가 만든 값을 바꾸지 않게.
    focus: () => $list.focus({ preventScroll: true }),
    title: () => '난수·토큰',
    /** 기억할 설정. 만든 값은 담지 않는다. */
    state: () => structuredClone(options),
    close: () => Promise.resolve(true),
    dispose() { results.clear(); $list.replaceChildren(); },
  };
}
