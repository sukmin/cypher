// 프로젝트 항목의 언어 프로필: Rust(Cargo 프로젝트, rust-analyzer).
//
// 프로젝트 항목(rust.js의 createProject)은 Rust와 Java가 한 벌을 함께 쓴다. 언어마다 다른 것(도구 찾기·설치, 새 프로젝트,
// 프로젝트 정보, 신뢰 확인 글, 분석 서버 띄우기와 서버별 알림, 화면 글)을 여기에 모은다. 모양은 lang-java.js와 같다.
// 함수가 받는 host는 rust.js가 항목마다 만드는 창구다(make·button·invoke·api·item·root()·setStatus·lsp()·data 등).
//
// Rust 프로젝트의 동작은 프로필로 나누기 전과 같아야 한다(기억 열쇠 cypher.rust.*도 그대로).

import { progressTitle } from './rust-lsp.js';
import { fenceOf } from './rust-langs.js';
import { cleanPath } from './empty.js';

const firstLine = (text) => String(text ?? '').split('\n')[0].slice(0, 400);

// ───────────────────────── 도구(여러 항목이 함께 쓴다) ─────────────────────────

let toolsAsked = null, toolsAt = 0;
/** cargo·rust-analyzer·rust-src가 있는지. 1분 동안은 앞서 알아본 것을 쓴다. */
function tools(api, fresh = false) {
  if (fresh || !toolsAsked || Date.now() - toolsAt > 60_000) {
    toolsAt = Date.now();
    toolsAsked = api.invoke('rust_tools', { root: null }).catch((err) => ({ error: String(err) }));
  }
  return toolsAsked;
}
let installing = null;
/** rust-analyzer와 rust-src를 rustup으로 설치한다. 출력은 한 줄씩 onLine으로. 설치 중이면 그 약속을 같이 기다린다. */
function install(api, onLine = () => {}) {
  if (installing) return installing;
  const channel = new api.Channel();
  channel.onmessage = (line) => onLine(String(line));
  installing = api.invoke('rust_tools_install', { root: null, onOutput: channel })
    .finally(() => { installing = null; tools(api, true); });
  return installing;
}

/** rust-analyzer 설정(initializationOptions이자 workspace/configuration의 답). */
const SETTINGS = {
  files: { watcher: 'server' },     // 밖에서 바뀐 파일은 서버가 스스로 본다
  checkOnSave: true,                // 저장하면 cargo check로 검사한다
  check: { command: 'check' },
};

export const rustProfile = {
  kind: 'rust',
  label: 'Rust 프로젝트',
  serverName: 'rust-analyzer',
  /** 호버·완성 문서의 이름 없는 코드를 강조할 언어. */
  language: 'rust',
  manifest: 'Cargo.toml',
  keys: {
    /** 신뢰한 프로젝트 폴더(분석을 켜면 그 프로젝트의 build.rs와 매크로가 실행된다). */
    trusted: 'cypher.rust.trusted',
    /** 최근에 연 프로젝트 폴더(빈 화면의 목록). */
    recent: 'cypher.rust.recent',
  },
  /** 분석 기능 모듈이 쓰는 서버 확장: ▶(experimental/runnables), 매크로 펼쳐 보기. */
  features: { runnables: true, macro: true },
  /** 심벌 찾기의 "담은 것 + 이름" 사이. */
  symbolJoint: '::',
  texts: {
    emptyHint: 'Cargo 프로젝트 폴더를 열거나 새로 만듭니다. 폴더를 여기로 끌어다 놓아도 됩니다.',
    pickTitle: 'Rust 프로젝트 폴더(Cargo.toml이 있는 폴더)',
    noManifestAsk: (parent) => `이 폴더에는 Cargo.toml이 없습니다.\n위쪽 폴더의 프로젝트를 열까요?\n\n${parent}`,
    noManifest: (path) => `Cargo.toml이 없는 폴더입니다: ${path}`,
    readError: (err) => `Cargo.toml을 읽지 못했습니다: ${err}`,
    whole: {
      title: 'Cargo 작업 공간의 패키지입니다',
      hint: '이 폴더는 Cargo 작업 공간에 든 패키지입니다. 작업 공간 전체를 열면 다른 패키지의 파일도 열 수 있습니다(정의로 가기, [문제]의 줄, 출력의 위치).',
      all: '작업 공간 전체 열기 (권장)',
      only: '이 폴더만 열기',
      label: '작업 공간',
    },
    memberOnly: (project, whole) => `${project}: Cargo 작업 공간(${whole})의 이 패키지만 열었습니다. 분석은 작업 공간 전체를 보지만, 다른 패키지의 파일은 열 수 없습니다.`,
    trust: ({ whole, upper }) => {
      // 위쪽에 Cargo 작업 공간이 있으면(이 폴더가 그 패키지) 분석은 작업 공간 전체를 불러, 다른 패키지의 것도 실행된다.
      const members = whole ? ` Cargo 작업 공간(${whole})에 든 다른 패키지의 빌드 스크립트·매크로도 함께 실행됩니다.` : '';
      const above = upper.length ? ` 위쪽 폴더의 Cargo 설정(작업 공간·.cargo\\config·rust-toolchain)도 함께 적용됩니다: ${upper.join(', ')}` : '';
      return `이 프로젝트는 아직 신뢰하지 않았습니다. 분석을 켜면 이 프로젝트의 빌드 스크립트(build.rs)와 매크로가 이 컴퓨터에서 실행됩니다.${members}${above}`;
    },
    runTrust: (root) => `이 프로젝트는 아직 신뢰하지 않았습니다.\n실행하면 이 프로젝트의 코드(build.rs·매크로·프로그램)가 이 컴퓨터에서 실행됩니다.\n\n${root}\n\n실행할까요?`,
    installed: 'rust-analyzer와 rust-src를 설치했습니다.',
    libraryBanner: () => '라이브러리 소스입니다(읽기 전용).',
    newFileHint: '예: utils.rs (a/b.rs처럼 사이 폴더도 됩니다)',
    newFolderHint: '예: tests',
  },
  /** Claude에 넣는 코드 블록의 언어. */
  fence: fenceOf,
  /** 라이브러리 소스의 짧은 이름(크레이트·표준 라이브러리 이름부터). 아니면 null. */
  libraryName(path) {
    const lib = /\\(?:registry\\src\\[^\\]+|git\\checkouts\\[^\\]+)\\(.+)$/i.exec(path) || /\\lib\\rustlib\\src\\rust\\library\\(.+)$/i.exec(path);
    return lib ? lib[1] : null;
  },
  /**
   * 나무에서 흐리게 보일 폴더: 코드 보기의 규칙(bin·build·out …)은 Rust에서 맞지 않는다(src\bin은 소스다).
   * 숨은 폴더(.git 등)와 뿌리의 target(빌드 산출물)만 흐리게 한다.
   */
  dimEntry: (entry, { atRoot }) => !!entry.dir && (String(entry.name).startsWith('.') || (atRoot && String(entry.name).toLowerCase() === 'target')),
  /** 분석 서버에 여는 파일의 languageId(아니면 null). */
  lspLanguage: (path, langOf) => (langOf(path) === 'rust' ? 'rust' : null),

  /** 프로젝트 정보: { manifest, name, parent(위쪽의 가장 가까운 프로젝트), whole(작업 공간의 뿌리), upper, error } */
  async projectInfo(invoke, path) {
    const info = await invoke('rust_project_info', { root: path });
    return {
      manifest: !!info.manifest,
      name: info.package || '',
      parent: info.parent_package || '',
      whole: typeof info.workspace_root === 'string' ? info.workspace_root : '',
      upper: Array.isArray(info.upper) ? info.upper : [],
      error: info.error || '',
      raw: info,
    };
  },
  /** 처음 여는 프로젝트에서 열 파일: src/main.rs, 없으면 src/lib.rs, Cargo.toml. */
  async firstFile(host) {
    const root = host.root();
    const candidates = ['src\\main.rs', 'src\\lib.rs', 'Cargo.toml'].map((rel) => host.join(root, rel));
    const stamps = await host.invoke('rust_stamps', { root, paths: candidates }).catch(() => []);
    return candidates.find((_, index) => stamps[index] != null) || null;
  },

  // ── 빈 화면 ──

  /** 도구 상태와 [설치]. */
  renderTools(host) {
    const { make, button, invoke, api, item } = host;
    const section = make('div', 'rust-tools');
    const head = make('div', 'rust-sec-head', '도구');
    const again = button('다시 확인', '도구를 다시 찾기', () => fill(true), 'rust-small');
    head.append(again);
    const rows = make('div', 'rust-tool-rows', '확인하는 중…');
    const actions = make('div', 'rust-tool-actions');
    const log = make('pre', 'rust-install-log');
    log.hidden = true;
    section.append(head, rows, actions, log);
    const line = (name, value, ok) => {
      const row = make('div', `rust-tool${ok ? '' : ' missing'}`);
      row.append(make('span', 'rust-tool-name', name), make('span', 'rust-tool-value', value));
      return row;
    };
    async function fill(fresh = false) {
      rows.textContent = '확인하는 중…';
      actions.replaceChildren();
      const found = await tools(api, fresh);
      if (found.error) { rows.textContent = `도구를 확인하지 못했습니다: ${found.error}`; return; }
      rows.replaceChildren(
        line('cargo', found.cargo || '없음', !!found.cargo),
        line('rust-analyzer', found.analyzer || '없음', !!found.analyzer),
        line('표준 라이브러리 소스(rust-src)', found.rust_src ? '있음' : '없음', found.rust_src),
      );
      if (!found.rustup && !found.cargo) {
        actions.append(make('span', '', 'Rust가 설치되어 있지 않습니다. rustup으로 설치한 뒤 [다시 확인]을 누르세요.'),
          button('rustup.rs 열기', 'https://rustup.rs', () => invoke('link_open', { target: 'https://rustup.rs/', cwd: item.cwd || '', openFile: false, line: null, col: null }).catch(() => {})));
      } else if (!found.analyzer || !found.rust_src) {
        if (!found.rustup) {
          actions.append(make('span', '', 'rustup이 없어 설치할 수 없습니다. rust-analyzer를 직접 설치해 주세요.'));
        } else {
          const go = button('설치', 'rustup component add rust-analyzer rust-src', async () => {
            go.disabled = true;
            go.textContent = '설치하는 중…';
            log.hidden = false;
            log.textContent = '';
            const ok = await install(api, (text) => { log.textContent = `${log.textContent}${text}\n`.slice(-6000); log.scrollTop = log.scrollHeight; })
              .catch((err) => { log.textContent += `${err}\n`; return false; });
            log.textContent += ok ? '설치했습니다.\n' : '설치하지 못했습니다.\n';
            fill(true);
          });
          actions.append(go, make('span', 'rust-dim', 'rustup으로 rust-analyzer와 rust-src를 설치합니다.'));
        }
      }
    }
    fill();
    return section;
  },

  /** 도구 줄의 [설치](분석 서버가 설치되어 있지 않을 때). 설치했으면 참. */
  install: (host, onLine) => install(host.api, onLine),

  /** 빈 화면의 [새 프로젝트…]. */
  newProject: {
    label: '새 프로젝트…',
    tip: 'cargo new로 새 프로젝트 만들기',
    /** 새 프로젝트 만들기(cargo new) 칸. 빈 화면의 상자를 이것으로 바꾼다. */
    show(host, box) {
      const { make, button, invoke, item } = host;
      const form = make('div', 'rust-form');
      const field = (label, input, extra) => {
        const row = make('label', 'rust-field');
        row.append(make('span', '', label), input);
        if (extra) row.append(extra);
        return row;
      };
      const $name = make('input');
      Object.assign($name, { placeholder: 'hello', spellcheck: false, autocomplete: 'off' });
      const $parent = make('input');
      Object.assign($parent, { value: item.cwd || '', spellcheck: false, autocomplete: 'off' });
      const browse = button('찾아보기…', '둘 폴더 고르기', async () => {
        const picked = await invoke('pick_folder', { start: $parent.value || item.cwd || '', title: '새 프로젝트를 둘 폴더' }).catch(() => null);
        if (picked) { $parent.value = picked; preview(); }
      });
      const kinds = make('div', 'rust-field rust-kinds');
      const radio = (value, label, checked) => {
        const wrap = make('label');
        const input = make('input');
        Object.assign(input, { type: 'radio', name: `rust-kind-${item.key}`, value, checked });
        wrap.append(input, ` ${label}`);
        return wrap;
      };
      kinds.append(make('span', '', '종류'), radio('bin', '실행 파일', true), radio('lib', '라이브러리', false));
      const git = make('label', 'rust-field');
      const $git = make('input');
      Object.assign($git, { type: 'checkbox', checked: true });
      git.append(make('span', '', ''), $git, ' git 저장소 만들기');
      const where = make('div', 'rust-form-where');
      const message = make('div', 'rust-form-msg');
      const create = button('만들기', 'cargo new', () => submit());
      const cancel = button('취소', '', () => host.renderEmpty());
      const actions = make('div', 'empty-actions');
      actions.append(create, cancel);
      form.append(make('div', 'empty-title', '새 프로젝트'), field('이름', $name), field('둘 곳', $parent, browse), kinds, git, where, actions, message);
      const preview = () => {
        const name = $name.value.trim();
        where.textContent = name && $parent.value.trim() ? `만들 폴더: ${host.join(cleanPath($parent.value), name)}` : '';
      };
      $name.oninput = preview;
      $parent.oninput = preview;
      const onEnter = (ev) => { if (ev.key === 'Enter' && !ev.isComposing && ev.keyCode !== 229) { ev.preventDefault(); submit(); } };
      $name.addEventListener('keydown', onEnter);
      $parent.addEventListener('keydown', onEnter);
      async function submit() {
        const name = $name.value.trim();
        const parent = host.norm(cleanPath($parent.value));
        if (!name) { message.textContent = '이름을 적어 주세요.'; $name.focus(); return; }
        if (!host.absolute(parent)) { message.textContent = '둘 곳은 전체 경로로 적어 주세요.'; $parent.focus(); return; }
        const kind = form.querySelector(`input[name="rust-kind-${item.key}"]:checked`)?.value || 'bin';
        create.disabled = true;
        create.textContent = '만드는 중…';
        message.textContent = '';
        try {
          const path = await invoke('rust_new_project', { parent, name, kind, vcs: $git.checked });
          // 여기서 만든 프로젝트는 빌드 스크립트·매크로가 없으니 묻지 않고 신뢰한다. 다만 위쪽 폴더의 Cargo 설정(작업 공간,
          // .cargo\config, rust-toolchain)이 함께 적용되므로, 그런 폴더가 있고 아직 신뢰하지 않았으면 묻는다(openProject).
          await host.openProject(path, { created: true });
        } catch (err) {
          message.textContent = String(err);
          create.disabled = false;
          create.textContent = '만들기';
        }
      }
      box.replaceChildren(form);
      $name.focus();
    },
  },

  // ── 분석 서버 ──

  lsp: {
    /** initialize 직후 준비됨으로 본다(rust-analyzer는 그 뒤의 일을 진행 알림으로 알린다). */
    readyOnStart: true,
    /** 띄울 때의 설정: createLsp에 넘길 것(Rust는 기다릴 것이 없어 바로 준다: 띄우는 때가 나누기 전과 같다). */
    options: () => ({ settings: SETTINGS }),
    /** 서버별 알림을 단다(시작 전에). */
    setup(client, host) {
      client.on('experimental/serverStatus', (params) => {
        const was = host.data.serverStatus?.quiescent;
        host.data.serverStatus = params && typeof params === 'object' ? params : null;
        // 인덱싱·검사가 끝나 조용해졌다: 그동안 빈 답을 받았을 수 있는 인레이 힌트·▶를 지금 탭에 대해 다시 묻는다.
        if (host.data.serverStatus?.quiescent === true && was !== true) host.hints().settled();
        host.progressSoon();
      });
    },
    /** 서버를 띄우거나 내릴 때 서버별 상태를 비운다. */
    reset(host) { host.data.serverStatus = null; },
    /** 준비된 서버가 바쁜지(진행 알림 밖의 것). */
    busy: (host) => host.data.serverStatus?.quiescent === false,
    /** 사이드바의 바쁜 글. */
    busyText: (_host, lsp) => (lsp?.progress()[0] ? `${progressTitle(lsp.progress()[0].title)} 중` : '분석 중'),
    /** 도구 줄의 분석 표시(준비된 서버): { text, tip, tone } */
    chipReady(host, lsp) {
      const serverStatus = host.data.serverStatus;
      const tasks = lsp?.progress() || [];
      let tip = lsp?.process ? `${lsp.process.version}\n${lsp.process.path}` : '';
      if (tasks.length) {
        const task = tasks[0];
        return {
          text: `${progressTitle(task.title)}${Number.isFinite(task.percentage) ? ` ${Math.round(task.percentage)}%` : ' 중…'}`,
          tip: [task.title, task.message].filter(Boolean).join(' — '),
          tone: 'busy',
        };
      }
      if (serverStatus?.quiescent === false) return { text: '분석 중…', tip, tone: 'busy' };
      if (serverStatus?.health === 'error' || serverStatus?.health === 'warning') {
        tip = firstLine(serverStatus.message) || tip;
        return { text: serverStatus.health === 'error' ? '분석 문제' : '분석 경고', tip, tone: serverStatus.health === 'error' ? 'fail' : 'warn' };
      }
      return { text: '분석 준비됨', tip, tone: 'ok' };
    },
    /** 띄우지 못했을 때 도구 줄의 버튼: [이름, 할 일] 또는 null(기본: [다시 시도]). */
    errorAction: (note, host) => (/설치되어 있지 않습니다/.test(note) ? ['설치', () => host.installFromChip()] : null),
    /**
     * 밖(Claude 세션 등)에서 바뀐 파일들(연 탭이 아닌 것): Rust 파일·Cargo.toml이 바뀌었으면 검사를 다시 돌린다
     * (rust-analyzer의 확장 알림. 연 탭은 다시 읽을 때 저장 알림을 보낸다).
     */
    externalChange(host, paths) {
      const lsp = host.client();
      if (paths.some((path) => /\.rs$|(^|\\)Cargo\.toml$/i.test(path)) && lsp?.state === 'ready') lsp.notify('rust-analyzer/runFlycheck', { textDocument: null });
    },
  },

  /** 실행([출력] 창의 cargo). */
  run: {
    clippy: (api) => tools(api).then((found) => !!found?.clippy),
  },
};
