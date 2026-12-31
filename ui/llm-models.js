// 로컬 LLM의 모델 고르기: 허깅페이스의 인기 모델과 검색, 받아 둔 모델, 모델 폴더, 컨텍스트 크기.
//
// - 인터넷에는 이 화면을 열었을 때 인기 목록이 오래됐거나(12시간), 사용자가 버튼을 누를 때만 나간다. 접속은 앱(llm_hub.rs)이 한다.
// - 화면은 모델의 id만 보낸다. 받는 곳·크기·해시는 앱이 정한다.
// - 받기는 화면을 닫아도 이어지고, 진행은 `llm-fetch` 소식으로 온다(항목이 여럿이면 모두 같이 받는다).
// - 모델이 메모리에 있는지는 앱이 바뀔 때마다 `llm-memory`로 알려 준다(물어보며 기다리지 않는다).
// - 검색해서 찾은 모델을 끝까지 받으면 그 검색어를 키워드 줄에 남긴다.

let api = null; // { invoke, listen, make, setStatus }
const views = new Set();
let keeping = false; // 답한 뒤에도 모델을 메모리에 남겨 두는지(앱을 켤 때마다 꺼진 채로 시작한다)
let held = { state: 'off', model: '', name: '' }; // 메모리에 있는 모델. state: off, loading, on
const progress = new Map(); // 받는 것의 id → { done, total, state }
const wanted = new Map();   // 검색해서 받는 모델의 id → 그 검색 결과. 앱의 목록에 오르기 전에 검색을 지워도 진행을 보여 준다

export function initModels(given) {
  api = given;
  api.listen('llm-fetch', ({ payload }) => {
    if (payload.state === 'get' || payload.state === 'check') progress.set(payload.id, payload);
    else { progress.delete(payload.id); wanted.delete(payload.id); }
    for (const view of views) view.news(payload);
  });
  let heard = false;
  const hear = (now) => { held = now; for (const view of views) view.kept(); };
  Promise.resolve(api.listen('llm-memory', ({ payload }) => { heard = true; hear(payload); }))
    .then(() => api.invoke('llm_memory')).then((now) => { if (!heard) hear(now); }).catch(() => {});
}

/** 모델이나 실행 엔진을 다운로드하는 중인지. */
export const downloading = () => progress.size > 0;

/** 지금 메모리에 있는(또는 불러오는 중인) 모델 { state, model, name }. */
export const memory = () => held;

/** [모델 유지]의 지금 값. */
export const keeps = () => keeping;

/** [모델 유지]를 켜거나 끈다(on이 없으면 앱의 값을 읽는다). 열린 로컬 LLM 화면이 모두 따라 바뀐다. */
export async function setKeep(on = null) {
  try { keeping = await api.invoke('llm_keep', { on }); } catch { return; }
  for (const view of views) view.kept();
}

const gb = (bytes) => `${(bytes / 1e9).toFixed(bytes >= 1e10 ? 0 : 1)}GB`;
const mib = (bytes) => `${(bytes / 2 ** 30).toFixed(bytes >= 10 * 2 ** 30 ? 0 : 1)}GB`;
const FITS = {
  gpu: ['빠름', '그래픽 메모리에 모두 들어갑니다'],
  mixed: ['보통', '일부를 CPU로 처리합니다'],
  slow: ['느림', '그래픽 메모리가 부족해 많은 부분을 CPU로 처리합니다'],
  no: ['메모리 부족', '이 PC의 메모리로는 실행하기 어렵습니다'],
};

/** 검색을 도와주는 키워드: [보일 말, 검색어, 툴팁] */
const KEYWORDS = [
  ['코딩', 'coder', '코딩에 맞춘 모델'],
  ['코딩 에이전트', 'devstral', 'Mistral AI의 코딩 에이전트용 모델'],
  ['한국어', 'exaone', 'LG AI연구원의 한국어 모델'],
  ['작고 빠름', '4B', '매개변수 40억 개 안팎의 작은 모델'],
  ['크지만 빠름', 'A3B', '일부만 계산하는 구조(MoE)라 크기에 비해 빠른 모델'],
  ['Qwen', 'qwen', 'Alibaba의 모델'],
  ['Gemma', 'gemma', 'Google의 모델'],
  ['Nemotron', 'nemotron', 'NVIDIA의 모델'],
];

const WORDS_KEY = 'cypher.llm.words';
const MAX_WORDS = 12;
const plain = (text) => text.trim().replace(/\s+/g, ' ').toLowerCase();

/** 저장한 키워드 { words: [검색어], from: { 받기 시작한 모델의 id: 그것을 찾은 검색어 } } */
function loadWords() {
  let kept = null;
  try { kept = JSON.parse(localStorage.getItem(WORDS_KEY)); } catch { /* 깨졌으면 빈 것으로 시작한다 */ }
  const words = Array.isArray(kept?.words) ? kept.words.filter((word) => typeof word === 'string' && word) : [];
  const from = kept?.from && typeof kept.from === 'object' ? Object.fromEntries(Object.entries(kept.from).filter(([, word]) => typeof word === 'string')) : {};
  return { words, from };
}
/** 키워드를 고쳐 저장하고 열린 화면을 모두 다시 그린다. */
function changeWords(change) {
  const kept = loadWords();
  change(kept);
  kept.words = kept.words.slice(-MAX_WORDS);
  try { localStorage.setItem(WORDS_KEY, JSON.stringify(kept)); } catch { /* 저장 공간이 차면 기억하지 않는다 */ }
  for (const view of views) view.words();
}
/** 검색해서 받기 시작한 모델 가운데 다 받은 것이 있으면 그 검색어를 키워드로 남긴다. 다시 켠 뒤에 이어 받은 것도 여기서 알게 된다. */
function keepWords(models) {
  const { from } = loadWords();
  const got = models.filter((model) => model.path && from[model.id]);
  if (!got.length) return;
  changeWords((kept) => {
    for (const { id } of got) {
      const word = kept.from[id];
      delete kept.from[id];
      if (KEYWORDS.some(([, known]) => plain(known) === plain(word))) continue; // 처음부터 있는 키워드
      kept.words = [...kept.words.filter((old) => plain(old) !== plain(word)), word];
    }
  });
}

/** host 안에 목록을 그린다. hooks: { current() → 지금 대화의 모델, use(id), close() } */
export function createModels(host, hooks) {
  const { invoke, make, setStatus } = api;
  let state = null, showing = false, turn = 0;
  let renewing = false, renewError = '';  // 인기 목록을 새로 받는 중인지, 받지 못한 이유
  let found = null, asking = 0;           // 검색 결과 { query, models, error, busy }
  const bars = new Map(); // id → [{ bar, text }] (검색 결과와 아래 목록에 함께 보일 수 있다)
  const missed = new Set(); // 목록에 없어 앱에 다시 물어본 다운로드

  const button = (label, action, className = '', tip = '') => {
    const b = make('button', className, label);
    if (tip) b.title = tip;
    b.onclick = (ev) => { ev.stopPropagation(); action(b); };
    return b;
  };

  async function load(fresh = false) {
    const mine = ++turn;
    try { state = await invoke('llm_state', { fresh }); } catch (e) { setStatus(String(e)); return; }
    keepWords(state.models);
    if (mine === turn && showing) draw();
  }

  /** 인기 목록을 새로 받는다. 받지 못하면 저장해 둔 목록을 그대로 보인다. */
  async function renew() {
    if (renewing) return;
    renewing = true;
    renewError = '';
    draw();
    try { await invoke('llm_hub_refresh'); } catch (e) { renewError = String(e); }
    renewing = false;
    load();
  }

  async function search() {
    const query = $query.value.trim().replace(/\s+/g, ' ');
    if (!query) return clearSearch();
    const mine = ++asking;
    found = { query, models: [], error: '', busy: true };
    draw();
    $list.scrollTop = 0;
    let models = [], error = '';
    try { models = await invoke('llm_hub_search', { query }); } catch (e) { error = String(e); }
    if (mine !== asking) return;
    found = { query, models, error, busy: false };
    draw();
  }
  function clearSearch() {
    asking += 1;
    found = null;
    $query.value = '';
    draw();
  }

  async function fetchModel(id) {
    const row = found?.models.find((model) => model.id === id);
    if (row) {
      wanted.set(id, row);
      changeWords((kept) => { kept.from[id] = found.query; });
    }
    progress.set(id, { id, done: 0, total: 0, state: 'get' });
    draw();
    try { await invoke('llm_fetch', { id }); } catch { /* 까닭은 소식으로 온다 */ }
  }

  function paintBar(id) {
    const now = progress.get(id);
    if (!now) return;
    const percent = now.total ? Math.floor((now.done * 100) / now.total) : 0;
    const label = now.state === 'check' ? `다운로드한 부분 확인 중 ${percent}%` : now.total ? `${gb(now.done)} / ${gb(now.total)} (${percent}%)` : '시작 중';
    for (const { bar, text } of bars.get(id) || []) {
      bar.value = percent;
      text.textContent = label;
    }
  }
  const addBar = (id, bar, text) => { bars.set(id, [...(bars.get(id) || []), { bar, text }]); };

  function removeButton(model) {
    let sure = false;
    return button('삭제', async (b) => {
      if (!sure) { sure = true; b.textContent = '삭제 확인'; return; }
      try { await invoke('llm_model_remove', { id: model.id }); } catch (e) { setStatus(String(e)); }
      if (loadWords().from[model.id]) changeWords((kept) => { delete kept.from[model.id]; });
      load();
    });
  }

  function modelRow(model) {
    const row = make('div', `llm-model${model.id === hooks.current() ? ' now' : ''}`);
    const main = make('div', 'llm-model-main');
    const head = make('div', 'llm-model-head');
    head.append(make('b', '', model.name));
    if (model.maker) head.append(make('span', 'llm-side-note', model.maker));
    if (model.builtin) head.append(make('span', 'llm-tag', '기본'));
    if (held.state === 'on' && held.model === model.id) head.append(make('span', 'llm-tag on', '메모리 사용 중'));
    const about = make('div', 'llm-side-note', [model.note, model.license].filter(Boolean).join(' · '));
    main.append(head, about);
    main.title = model.detail || '';
    const [fitName, fitTip] = FITS[model.fit] || ['', ''];
    const fit = make('span', `llm-fit ${model.fit}`, fitName);
    fit.title = fitTip;
    const size = make('span', 'llm-size', gb(model.size));
    const act = make('div', 'llm-model-act');
    if (progress.has(model.id) || model.fetching) {
      if (!progress.has(model.id)) progress.set(model.id, { id: model.id, done: 0, total: 0, state: 'get' });
      const bar = make('progress');
      bar.max = 100;
      const text = make('span', 'llm-side-note');
      addBar(model.id, bar, text);
      const side = make('div', 'llm-bar');
      side.append(bar, text);
      act.append(side, button('중지', () => invoke('llm_fetch_stop', { id: model.id })));
      paintBar(model.id);
    } else if (model.path && state.engine) {
      act.append(model.id === hooks.current() ? make('span', 'llm-tag on', '사용 중') : button('사용', () => hooks.use(model.id), 'llm-main-button'));
      if (model.removable) act.append(removeButton(model));
    } else if (model.path) {
      act.append(button('엔진 다운로드', () => fetchModel('engine'), 'llm-main-button', `모델 실행 프로그램(llama.cpp), ${Math.round(state.engine_size / 1e6)}MB`));
    } else {
      act.append(button(model.partial ? '이어서 다운로드' : '다운로드', () => fetchModel(model.id), 'llm-main-button', model.partial ? `${gb(model.partial)} 완료` : ''));
      if (model.removable) act.append(removeButton(model));
    }
    if (model.page) act.append(button('정보', () => invoke('link_open', { target: model.page, cwd: '', openFile: false, line: null, col: null }).catch((e) => setStatus(String(e))), '', model.page));
    row.append(main, fit, size, act);
    return row;
  }

  // 제목 줄과 검색 칸은 한 번만 만든다. 목록과 함께 다시 만들면 글을 치는 중에 초점과 한글 조합이 끊긴다.
  const $head = make('div', 'llm-side-head'), $pc = make('div', 'llm-pc'), $finder = make('div', 'llm-finder'), $list = make('div', 'llm-models');
  const $query = make('input');
  Object.assign($query, { type: 'text', placeholder: '허깅페이스에서 모델 검색', spellcheck: false, maxLength: 100 });
  $query.setAttribute('aria-label', '모델 검색');
  $query.onkeydown = (ev) => {
    if (ev.isComposing) return;
    if (ev.key === 'Enter') { ev.preventDefault(); search(); }
    if (ev.key === 'Escape' && (found || $query.value)) { ev.preventDefault(); ev.stopPropagation(); clearSearch(); }
  };
  const $words = make('div', 'llm-words');
  function drawWords() {
    const find = (word) => { $query.value = word; search(); };
    $words.replaceChildren(...KEYWORDS.map(([label, word, tip]) => button(label, () => find(word), '', `${tip} · 검색어 ${word}`)), ...loadWords().words.map((word) => {
      const chip = make('span', 'llm-word');
      const remove = button('×', () => { changeWords((kept) => { kept.words = kept.words.filter((old) => old !== word); }); $query.focus(); }, 'close', '키워드 삭제');
      remove.setAttribute('aria-label', `키워드 ${word} 삭제`);
      chip.append(button(word, () => find(word), 'llm-word-text', `저장한 키워드 · ${word}`), remove);
      return chip;
    }));
  }
  drawWords();
  $finder.append($query, button('검색', search), $words);
  $head.append(make('h2', '', '모델'), button('새로 고침', () => { load(true); renew(); }), button('닫기', hooks.close));

  function draw() {
    if (!showing || !state) return;
    const scroll = $list.scrollTop;
    bars.clear();
    const device = [...state.devices].sort((a, b) => b.total - a.total)[0];
    $pc.textContent = [
      device ? `${device.name} ${mib(device.total)} (남음 ${mib(device.free)})` : state.engine ? '그래픽 장치 없음(CPU로 처리)' : '',
      `메모리 ${mib(state.memory)}`, state.disk_free == null ? '' : `디스크 남음 ${gb(state.disk_free)}`,
    ].filter(Boolean).join(' · ');
    const list = document.createDocumentFragment();
    if (progress.has('engine')) {
      const bar = make('progress'), text = make('span', 'llm-side-note'), side = make('div', 'llm-bar wide');
      bar.max = 100;
      addBar('engine', bar, text);
      side.append(make('span', '', '엔진'), bar, text, button('중지', () => invoke('llm_fetch_stop', { id: 'engine' })));
      list.append(side);
      paintBar('engine');
    }
    const coming = [...progress.keys()].filter((id) => wanted.has(id) && !state.models.some((model) => model.id === id)).map((id) => ({ ...wanted.get(id), path: null, partial: 0, fetching: true }));
    const ready = state.models.filter((model) => model.path), rest = [...coming, ...state.models.filter((model) => !model.path)];
    const group = (name, models, ...beside) => {
      const title = make('div', 'llm-group');
      title.append(make('h3', '', name), ...beside);
      list.append(title, ...models.map(modelRow));
    };
    if (found) {
      group(`"${found.query}" 검색 결과`, found.models.map((model) => state.models.find((known) => known.id === model.id) || { ...model, path: null, partial: 0, fetching: false }),
        make('span', 'llm-side-note', found.busy ? '검색 중…' : found.error || (found.models.length ? '누구나 올릴 수 있으므로 올린 사람을 확인하세요.' : '사용할 수 있는 모델이 없습니다.')), button('지우기', clearSearch));
    }
    if (!ready.length) list.append(make('div', 'llm-side-note llm-first', '모델을 하나 다운로드하면 바로 사용할 수 있습니다. 처음이라면 기본 모델을 권장합니다.'));
    else group('사용 가능한 모델', ready);
    const when = state.hub_at ? `${new Date(state.hub_at * 1000).toLocaleString('ko-KR', { month: 'long', day: 'numeric', hour: 'numeric', minute: '2-digit' })} 기준` : '';
    group(state.hub_at ? '허깅페이스 인기 모델' : '추천 모델', rest, make('span', `llm-side-note${renewError ? ' bad' : ''}`, renewing ? '목록 갱신 중…' : [renewError, when].filter(Boolean).join(' ')));
    const folder = make('div', 'llm-setting');
    folder.append(make('span', 'llm-setting-name', '모델 폴더'), make('span', 'llm-path', state.folder), button('변경', async () => {
      const path = await invoke('pick_folder', { start: state.folder, title: '모델 폴더' });
      if (path) setFolder(path);
    }));
    if (state.custom_folder) folder.append(button('기본 폴더로', () => setFolder(null)));
    const context = make('div', 'llm-setting');
    const select = make('select');
    for (const size of state.contexts) {
      const option = make('option', '', `${size / 1024}K`);
      option.value = size;
      select.append(option);
    }
    select.value = state.context;
    select.setAttribute('aria-label', '컨텍스트 크기');
    select.onchange = async () => { try { await invoke('llm_choose', { context: Number(select.value) }); setStatus('다음 요청부터 적용됩니다.'); } catch (e) { setStatus(String(e)); } };
    context.append(make('span', 'llm-setting-name', '컨텍스트'), select, make('span', 'llm-side-note', '크게 설정하면 긴 대화를 기억하지만 메모리를 더 사용합니다.'));
    const settings = make('div', 'llm-settings');
    settings.append(folder, make('div', 'llm-side-note', 'GGUF 파일이 있는 폴더를 선택하면 그 모델도 목록에 표시됩니다.'), context);
    const memory = make('div', 'llm-setting');
    const keep = make('input'), keepLabel = make('label', 'llm-keep');
    Object.assign(keep, { type: 'checkbox', checked: keeping });
    keep.onchange = () => setKeep(keep.checked);
    keepLabel.append(keep, '답변 후에도 모델 유지');
    memory.append(make('span', 'llm-setting-name', '메모리'), keepLabel);
    if (held.state === 'on') memory.append(button('메모리 해제', async () => { try { await invoke('llm_unload'); setStatus('모델을 메모리에서 해제했습니다.'); } catch (e) { setStatus(String(e)); } load(); }));
    memory.append(make('span', 'llm-side-note', '끄면 답변할 때만 메모리를 사용합니다. 켜면 다음 답변이 빨라지고, 10분 동안 사용하지 않으면 해제합니다.'));
    settings.append(memory);
    list.append(settings);
    $list.replaceChildren(list);
    $list.scrollTop = scroll;
    if ($list.parentNode !== host) host.replaceChildren($head, $pc, $finder, $list);
  }

  async function setFolder(path) {
    try { await invoke('llm_folder', { path }); } catch (e) { setStatus(String(e)); }
    load();
  }

  const onKey = (ev) => {
    if (!showing || ev.key !== 'Escape' || ev.isComposing) return;
    ev.preventDefault();
    ev.stopPropagation();
    hooks.close();
  };
  host.addEventListener('keydown', onKey);

  const view = {
    kept() { hooks.kept?.(); draw(); },
    words: drawWords,
    news(payload) {
      if (payload.state === 'failed') setStatus(`다운로드하지 못했습니다: ${payload.error}`);
      if (!showing) return;
      if (payload.state !== 'get' && payload.state !== 'check') {
        missed.delete(payload.id);
        load(true);
      } else if (bars.has(payload.id)) paintBar(payload.id);
      // 목록에 없는 것을 받고 있다(다른 화면에서 시작했다): 한 번만 다시 읽는다. 소식은 1초에도 몇 번씩 온다.
      else if (!missed.has(payload.id)) { missed.add(payload.id); load(); }
    },
  };
  views.add(view);

  return {
    show() {
      showing = true;
      if (!state) host.replaceChildren(make('div', 'llm-empty', '모델을 확인하는 중…'));
      // 목록이 오래됐으면 스스로 새로 받는다. 그동안은 저장해 둔 것을 보인다.
      load().then(() => { if (showing && state?.hub_old) renew(); });
    },
    hide() { showing = false; },
    /** 지금 고른 모델을 바로 쓸 수 있는지. */
    async usable() {
      const now = await invoke('llm_state', { fresh: false });
      return now.engine && now.models.some((model) => model.id === (hooks.current() || now.selected) && model.path);
    },
    dispose() { views.delete(view); },
  };
}
