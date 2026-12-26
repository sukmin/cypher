// 로컬 LLM의 모델 고르기: 받을 수 있는 모델의 목록(허깅페이스)과 받아 둔 모델, 모델 폴더, 컨텍스트 크기.
//
// - 인터넷에는 사용자가 [받기]를 누를 때만 나간다. 받는 곳·크기·해시는 앱(llm.rs)에 정해져 있다.
// - 받기는 화면을 닫아도 이어지고, 진행은 `llm-fetch` 소식으로 온다(항목이 여럿이면 모두 같이 받는다).

let api = null; // { invoke, listen, make, setStatus }
const views = new Set();
let keeping = false; // 답한 뒤에도 모델을 메모리에 남겨 두는지(앱을 켤 때마다 꺼진 채로 시작한다)
const progress = new Map(); // 받는 것의 id → { done, total, state }

export function initModels(given) {
  api = given;
  api.listen('llm-fetch', ({ payload }) => {
    if (payload.state === 'get' || payload.state === 'check') progress.set(payload.id, payload);
    else progress.delete(payload.id);
    for (const view of views) view.news(payload);
  });
}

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
  slow: ['느림', '그래픽 메모리가 모자라 많은 부분을 CPU로 처리합니다'],
  no: ['메모리 부족', '이 PC의 메모리로는 돌리기 어렵습니다'],
};

/** host 안에 목록을 그린다. hooks: { current() → 지금 대화의 모델, use(id), close() } */
export function createModels(host, hooks) {
  const { invoke, make, setStatus } = api;
  let state = null, showing = false, turn = 0;
  const bars = new Map(); // id → { bar, text }

  const button = (label, action, className = '', tip = '') => {
    const b = make('button', className, label);
    if (tip) b.title = tip;
    b.onclick = (ev) => { ev.stopPropagation(); action(b); };
    return b;
  };

  async function load(fresh = false) {
    const mine = ++turn;
    try { state = await invoke('llm_state', { fresh }); } catch (e) { setStatus(String(e)); return; }
    if (mine === turn && showing) draw();
  }

  async function fetchModel(id) {
    progress.set(id, { id, done: 0, total: 0, state: 'get' });
    draw();
    try { await invoke('llm_fetch', { id }); } catch { /* 까닭은 소식으로 온다 */ }
  }

  function paintBar(id) {
    const at = bars.get(id), now = progress.get(id);
    if (!at || !now) return;
    const percent = now.total ? Math.floor((now.done * 100) / now.total) : 0;
    at.bar.value = percent;
    at.text.textContent = now.state === 'check' ? `받은 부분 확인 중 ${percent}%` : now.total ? `${gb(now.done)} / ${gb(now.total)} (${percent}%)` : '시작하는 중';
  }

  function modelRow(model) {
    const row = make('div', `llm-model${model.id === hooks.current() ? ' now' : ''}`);
    const main = make('div', 'llm-model-main');
    const head = make('div', 'llm-model-head');
    head.append(make('b', '', model.name));
    if (model.maker) head.append(make('span', 'llm-side-note', model.maker));
    if (model.builtin) head.append(make('span', 'llm-tag', '기본'));
    if (state.loaded === model.id) head.append(make('span', 'llm-tag on', '메모리에 있음'));
    const about = make('div', 'llm-side-note', [model.note, model.license].filter(Boolean).join(' · '));
    main.append(head, about);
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
      bars.set(model.id, { bar, text });
      const side = make('div', 'llm-bar');
      side.append(bar, text);
      act.append(side, button('멈추기', () => invoke('llm_fetch_stop', { id: model.id })));
      paintBar(model.id);
    } else if (model.path && state.engine) {
      act.append(model.id === hooks.current() ? make('span', 'llm-tag on', '사용 중') : button('사용', () => hooks.use(model.id), 'llm-main-button'));
      if (model.removable) {
        let sure = false;
        act.append(button('삭제', async (b) => {
          if (!sure) { sure = true; b.textContent = '정말 삭제'; return; }
          try { await invoke('llm_model_remove', { id: model.id }); } catch (e) { setStatus(String(e)); }
          load();
        }));
      }
    } else if (model.path) {
      act.append(button('엔진 받기', () => fetchModel('engine'), 'llm-main-button', `모델을 돌리는 프로그램(llama.cpp), ${Math.round(state.engine_size / 1e6)}MB`));
    } else {
      act.append(button(model.partial ? '이어 받기' : '받기', () => fetchModel(model.id), 'llm-main-button', model.partial ? `${gb(model.partial)} 받음` : ''));
    }
    if (model.page) act.append(button('소개', () => invoke('link_open', { target: model.page, cwd: '', openFile: false, line: null, col: null }).catch((e) => setStatus(String(e))), '', model.page));
    row.append(main, fit, size, act);
    return row;
  }

  function draw() {
    if (!showing || !state) return;
    const scroll = host.querySelector('.llm-models')?.scrollTop || 0;
    bars.clear();
    const head = make('div', 'llm-side-head');
    head.append(make('h2', '', '모델'), button('새로 고침', () => load(true)), button('닫기', hooks.close));
    const device = [...state.devices].sort((a, b) => b.total - a.total)[0];
    const pc = make('div', 'llm-pc', [
      device ? `${device.name} ${mib(device.total)} (남음 ${mib(device.free)})` : state.engine ? '그래픽 장치 없음(CPU로 처리)' : '',
      `메모리 ${mib(state.memory)}`, state.disk_free == null ? '' : `디스크 남음 ${gb(state.disk_free)}`,
    ].filter(Boolean).join(' · '));
    const list = make('div', 'llm-models');
    if (progress.has('engine')) {
      const bar = make('progress'), text = make('span', 'llm-side-note'), side = make('div', 'llm-bar wide');
      bar.max = 100;
      bars.set('engine', { bar, text });
      side.append(make('span', '', '엔진'), bar, text, button('멈추기', () => invoke('llm_fetch_stop', { id: 'engine' })));
      list.append(side);
      paintBar('engine');
    }
    const ready = state.models.filter((model) => model.path), rest = state.models.filter((model) => !model.path);
    const group = (name, models) => { if (models.length) list.append(make('h3', '', name), ...models.map(modelRow)); };
    if (!ready.length) list.append(make('div', 'llm-side-note llm-first', '모델을 하나 받으면 바로 쓸 수 있습니다. 처음이면 기본 모델을 권합니다.'));
    group('바로 쓸 수 있는 모델', ready);
    group('허깅페이스에서 받기', rest);
    const folder = make('div', 'llm-setting');
    folder.append(make('span', 'llm-setting-name', '모델 폴더'), make('span', 'llm-path', state.folder), button('바꾸기', async () => {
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
    select.onchange = async () => { try { await invoke('llm_choose', { context: Number(select.value) }); setStatus('다음 요청부터 바뀝니다.'); } catch (e) { setStatus(String(e)); } };
    context.append(make('span', 'llm-setting-name', '컨텍스트'), select, make('span', 'llm-side-note', '크면 긴 대화를 기억하지만 메모리를 더 씁니다.'));
    const settings = make('div', 'llm-settings');
    settings.append(folder, make('div', 'llm-side-note', '받아 둔 GGUF 파일이 있는 폴더를 고르면 그 모델도 목록에 나옵니다.'), context);
    const memory = make('div', 'llm-setting');
    const keep = make('input'), keepLabel = make('label', 'llm-keep');
    Object.assign(keep, { type: 'checkbox', checked: keeping });
    keep.onchange = () => setKeep(keep.checked);
    keepLabel.append(keep, '답한 뒤에도 모델 유지');
    memory.append(make('span', 'llm-setting-name', '메모리'), keepLabel);
    if (state.loaded) memory.append(button('지금 내리기', async () => { try { await invoke('llm_unload'); setStatus('모델을 메모리에서 내렸습니다.'); } catch (e) { setStatus(String(e)); } load(); }));
    memory.append(make('span', 'llm-side-note', '끄면 답할 때만 올렸다가 바로 내립니다. 켜면 다음 답이 빨라지고, 10분 동안 쓰지 않으면 내립니다.'));
    settings.append(memory);
    list.append(settings);
    host.replaceChildren(head, pc, list);
    list.scrollTop = scroll;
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
    news(payload) {
      if (payload.state === 'failed') setStatus(`받지 못했습니다: ${payload.error}`);
      if (!showing) return;
      if (payload.state === 'get' || payload.state === 'check') { if (bars.has(payload.id)) paintBar(payload.id); else draw(); } else load(true);
    },
  };
  views.add(view);

  return {
    show() {
      showing = true;
      host.replaceChildren(make('div', 'llm-empty', '모델을 살펴보는 중…'));
      load();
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
