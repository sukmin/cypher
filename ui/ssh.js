// SSH 세션: 접속할 곳을 고르거나 적는 창, 저장해 둔 서버 목록.
//
// 서버는 주소·포트·이름과 계정(사용자 이름, 비밀번호)을 저장할 수 있다. 사용자 이름과 비밀번호는 선택이다: 비워 두면
// 접속할 때마다 세션 화면에서 묻는다(키보드 대화식). 처음 보는 서버의 키, 키 파일의 암호, 일회용 번호는 늘 세션 화면에서 묻는다.
// 저장한 서버 목록은 앱이 `%APPDATA%\cypher\ssh\hosts.json`에 두고(ssh_vault.rs), 비밀번호는 이 PC의 Windows 계정으로 암호화해 적는다.
// 화면에는 비밀번호를 돌려주지 않는다: 접속할 때 앱이 주소·포트·사용자 이름이 같은 저장 줄에서 직접 꺼내 쓴다.
// 저장한 비밀번호는 내장 SSH가 서버가 비밀번호를 물을 때 한 번만 대신 답하고, 틀리면 지금처럼 세션 화면에서 묻는다.
// ~/.ssh/config에 User를 적어 둔 호스트는 그 사용자로 접속한다(사용자 이름을 묻지 않는다).
// 접속은 Cypher에 든 SSH(앱의 sshc 모듈)로 한다. ~/.ssh/config·키 파일·known_hosts·SSH 에이전트(Windows OpenSSH, Pageant)를
// 명령줄의 ssh처럼 쓴다. 같은 워크스페이스에서 같은 서버에 같은 사용자로 인증을 마친 연결이 있으면 그 연결을 같이 써서
// 비밀번호를 다시 묻지 않는다. 연결 복제(SSH 탭이나 세션의 오른쪽 클릭 → 세션 복제, 바로 옆 탭으로 열림)는 사용자 이름도 묻지 않는다.
// ~/.ssh/config에서 내장 SSH가 따르지 못하는 설정(경유, 포트 포워딩, 원격 명령, 따질 수 없는 Match 등)이 걸리면 그 세션은
// Windows의 OpenSSH(ssh.exe)로 띄운다(저장한 사용자 이름은 -l로 넘기고, 모르면 띄우기 전에 묻는다. 저장한 비밀번호는 쓰지 못한다).
// 예전 판은 서버 목록을 이 컴퓨터의 화면 저장 공간(localStorage)에 두었다: 앱의 파일이 아직 없으면 한 번 옮겨 온다.

import { exportConnections, importConnections, onConnsImported } from './conns.js';

const LEGACY_KEY = 'cypher.ssh.hosts';
const MAX_FIELD = 256;

let api = null; // { invoke, make, openPopup, setStatus, placeText(묶음) → 화면에 적을 이름, connect(spec, opts) → Promise<세션 | null> }
/** 저장한 서버(앱이 준 것. 비밀번호는 없다): { id, name, target, port, user, has_password } */
let hosts = [];
let loaded = null; // 처음 읽기(옮겨 오기 포함)를 기다리는 약속

export function initSsh(given) {
  api = given;
  loaded = refreshHosts();
  // SSH 서버를 가져왔으면(이 창이나 설정 → 접속 정보에서) 목록을 다시 읽는다.
  onConnsImported((kind) => { if (kind === 'ssh') loaded = refreshHosts(); });
}

/** 저장한 서버 목록을 앱에서 다시 읽는다. 앱의 파일이 아직 없고 예전 목록이 있으면 옮겨 온다. */
export async function refreshHosts() {
  try {
    let listed = await api.invoke('ssh_saved');
    if (listed.fresh) {
      const legacy = readLegacy();
      if (legacy.length) {
        listed = await api.invoke('ssh_saved_migrate', { hosts: legacy });
        try { localStorage.removeItem(LEGACY_KEY); } catch { /* 지우지 못해도 다시 옮기지 않는다(파일이 생겼다) */ }
      }
    }
    hosts = listed.hosts || [];
  } catch (err) {
    api.setStatus(String(err));
  }
  return hosts;
}

function readLegacy() {
  let stored = [];
  try { stored = JSON.parse(localStorage.getItem(LEGACY_KEY) || '[]'); } catch { /* 깨진 기록은 버린다 */ }
  if (!Array.isArray(stored)) return [];
  return stored.map(cleanSpec).filter(Boolean).map(({ target, port, name }) => ({ target, port: port || null, name: name || '' }));
}

/** 주소에서 사용자 이름(`user@`)을 뗀다: 예전에 `user@host`로 저장한 세션도 주소만 남긴다. */
const hostOnly = (target) => target.slice(target.lastIndexOf('@') + 1).trim();

/** 사용자 이름으로 쓸 수 있는지: 제어 문자가 없고 `-`로 시작하지 않는다(`user@domain`·`DOMAIN\user`는 받는다). */
const okUser = (user) => !user.startsWith('-') && !/[\u0000-\u001f\u007f]/.test(user) && user.length <= MAX_FIELD;

/**
 * 접속할 곳을 저장·전달하기 좋게 다듬는다: 주소·포트·이름·사용자 이름만 남기고(예전에 저장한 키 파일·추가 옵션은 버린다),
 * 빈 값은 뺀다. 쓸 수 없으면 null. 비밀번호는 여기에 담지 않는다.
 */
export function cleanSpec(spec) {
  if (!spec || typeof spec !== 'object') return null;
  const text = (value) => (typeof value === 'string' ? value.trim() : '');
  const target = hostOnly(text(spec.target));
  if (!target) return null;
  const port = Number(spec.port);
  const user = text(spec.user);
  return {
    target,
    ...(text(spec.name) ? { name: text(spec.name) } : {}),
    ...(Number.isInteger(port) && port > 0 && port < 65536 ? { port } : {}),
    ...(user && okUser(user) ? { user } : {}),
  };
}

/** 사이드바와 창 제목에 보일 이름: 붙여 둔 이름, 없으면 주소(포트가 있으면 함께). */
export const specLabel = (spec) => spec?.name || (spec?.target ? `${spec.target}${spec.port ? `:${spec.port}` : ''}` : '');

/** 계정과 서버: `사용자@주소:포트`(사용자 이름이 없으면 주소만). */
const accountText = (spec) => `${spec.user ? `${spec.user}@` : ''}${spec.target}${spec.port ? `:${spec.port}` : ''}`;

/** 저장한 서버를 접속할 곳으로. */
const specOf = (host) => cleanSpec({ target: host.target, port: host.port, name: host.name, user: host.user });

/** 두 접속이 같은 계정인지(주소·포트·사용자 이름. 이름은 보지 않는다). */
const sameAccount = (a, b) => a.target.toLowerCase() === b.target.toLowerCase() && (a.port || 0) === (b.port || 0) && (a.user || '') === (b.user || '');

/** 저장해 둔 서버 목록(시험·빠른 이동·탭 메뉴용). 앱에서 읽어 둔 것을 준다. */
export const savedHosts = () => hosts.map((host) => ({ ...specOf(host), id: host.id, hasPassword: !!host.has_password }));

/** 그 접속(계정)이 저장돼 있는지. */
export const isSaved = (spec) => hosts.some((host) => sameAccount(specOf(host), spec));

/**
 * 서버를 저장한다(세션 메뉴의 "이 서버 저장"): 같은 계정이 이미 있으면 그 줄을 고친다. 비밀번호는 저장하지 않는다
 * (저장하려면 SSH 접속 창의 [편집]에서 입력한다). 저장했으면 참.
 */
export async function saveHost(spec) {
  const clean = cleanSpec(spec);
  if (!clean) return false;
  try {
    await api.invoke('ssh_saved_save', { host: { target: clean.target, port: clean.port || 0, name: clean.name || '', user: clean.user || '', password: '' } });
    await refreshHosts();
    return true;
  } catch (err) {
    api.setStatus(String(err));
    return false;
  }
}

/**
 * 주소 칸과 포트 칸에 적은 것을 읽는다. 주소 칸에 포트를 붙여 적었으면(`host:2222`, `[::1]:2222`) 포트를 떼어 낸다.
 * 주소 칸에 `사용자@주소`를 적었으면 사용자 이름을 떼어 준다(`user`). { target, port, user? } 또는 { problem: 까닭, field }.
 */
function readAddress(given, portText) {
  let target = (given || '').trim();
  let port = (portText || '').trim();
  let user = '';
  if (!target) return { problem: '접속할 주소를 입력하세요.', field: 'target' };
  const at = target.lastIndexOf('@');
  if (at >= 0) { user = target.slice(0, at).trim(); target = target.slice(at + 1).trim(); }
  // `host:2222`(콜론이 하나뿐인 것. 대괄호 없는 IPv6 주소는 콜론이 여럿이라 그대로 둔다)나 `[IPv6 주소]:2222`
  const joined = /^([^:[\]]+):(\d{1,5})$/.exec(target) || /^\[([^\]]+)\](?::(\d{1,5}))?$/.exec(target);
  if (joined && !joined[2]) target = joined[1];
  else if (joined) {
    if (port && port !== joined[2]) return { problem: '포트는 포트 칸에만 입력하세요.', field: 'port' };
    [target, port] = [joined[1], joined[2]];
  }
  if (!target || /\s/.test(target) || target.startsWith('-')) return { problem: '주소는 공백 없이 입력하세요.', field: 'target' };
  if (port && !(/^\d{1,5}$/.test(port) && Number(port) > 0 && Number(port) < 65536)) return { problem: '포트는 1~65535의 숫자입니다.', field: 'port' };
  return { target, port: port ? Number(port) : 0, user };
}

/**
 * SSH 접속 창. 저장해 둔 서버나 ~/.ssh/config의 호스트를 누르면 바로 접속하고, 아래 칸에 새로 적어 접속하거나 저장한다.
 * `opts`는 만들 세션에 그대로 넘긴다(워크스페이스, 폴더, 화면에 놓는 방식). `fill`은 칸에 미리 채워 둘 저장한 서버(편집할 때).
 */
export async function showSsh(opts = {}, fill = null) {
  const { invoke, make, openPopup, setStatus } = api;
  await loaded;
  const fromConfig = await invoke('ssh_hosts').catch(() => []);
  const connect = (spec, password = '') => {
    const clean = cleanSpec(spec);
    if (!clean) return;
    close();
    api.connect(clean, { ...opts, ...(password ? { password } : {}) });
  };

  const field = (labelText, placeholder, value = '', title = '', type = 'text') => {
    const row = make('label', 'ssh-field');
    const input = make('input');
    Object.assign(input, { placeholder, value: value ?? '', spellcheck: false, autocomplete: type === 'password' ? 'new-password' : 'off', title, type });
    row.append(make('span', '', labelText), input);
    return { row, input };
  };
  const stored = !!fill?.id && hosts.some((host) => host.id === fill.id);
  const keeps = stored && !!fill.has_password;
  const target = field('주소', '예: 192.168.0.10, example.com, ~/.ssh/config의 호스트', fill?.target);
  const port = field('포트', '(선택) 기본 22', fill?.port ? String(fill.port) : '');
  const user = field('사용자 이름', '(선택) 비우면 접속할 때 묻습니다', fill?.user);
  const password = field('비밀번호', keeps ? '(저장됨 · 비워 두면 그대로)' : '(선택) 비우면 접속할 때 묻습니다', '', '', 'password');
  const name = field('이름', '(선택) 사이드바에 표시할 이름', fill?.name);
  port.input.inputMode = 'numeric';
  // 저장해 둔 비밀번호 지우기(편집할 때, 저장해 둔 것이 있을 때만).
  const forget = make('label', 's3-check ssh-forget');
  const forgetBox = make('input');
  forgetBox.type = 'checkbox';
  forget.append(forgetBox, make('span', '', '저장한 비밀번호 삭제'));
  forget.hidden = !keeps;
  forgetBox.onchange = () => { password.input.disabled = forgetBox.checked; if (forgetBox.checked) password.input.value = ''; };
  // 편집 중에 계정(주소·포트·사용자 이름)을 바꾸면 저장한 비밀번호는 그 계정의 것이 아니라서 쓰지 않는다: 안내를 바꾼다.
  const sameAsSaved = () => target.input.value.trim() === (fill?.target || '') && port.input.value.trim() === (fill?.port ? String(fill.port) : '')
    && user.input.value.trim() === (fill?.user || '');
  const syncKeep = () => {
    const kept = keeps && sameAsSaved();
    password.input.placeholder = kept ? '(저장됨 · 비워 두면 그대로)' : '(선택) 비우면 접속할 때 묻습니다';
    forget.hidden = !kept;
    // 체크 칸을 숨길 때 체크와 비밀번호 칸 잠금도 푼다(그대로 두면 새 계정의 비밀번호를 칠 수 없다).
    if (!kept && forgetBox.checked) { forgetBox.checked = false; password.input.disabled = false; }
  };
  for (const input of [target.input, port.input, user.input]) input.addEventListener('input', syncKeep);

  const problem = make('p', 'form-problem', '');
  /** 칸에 적은 것을 읽는다. 잘못됐으면 까닭을 보여 주고 null. */
  const read = () => {
    problem.textContent = '';
    const address = readAddress(target.input.value, port.input.value);
    if (address.problem) { problem.textContent = address.problem; (address.field === 'port' ? port : target).input.focus(); return null; }
    let account = user.input.value.trim();
    if (address.user) {
      if (account && account !== address.user) { problem.textContent = '사용자 이름은 사용자 이름 칸에만 입력하세요.'; user.input.focus(); return null; }
      account = address.user;
    }
    if (account && !okUser(account)) { problem.textContent = '사용자 이름이 올바르지 않습니다.'; user.input.focus(); return null; }
    if (password.input.value && !account) { problem.textContent = '비밀번호를 쓰려면 사용자 이름도 입력하세요.'; user.input.focus(); return null; }
    if (/[\r\n]/.test(password.input.value)) { problem.textContent = '비밀번호에는 줄 바꿈을 넣을 수 없습니다.'; password.input.focus(); return null; }
    return cleanSpec({ target: address.target, port: address.port, name: name.input.value, user: account });
  };
  /** 적은 것을 저장한다(편집 중이면 그 줄을). 저장했으면 저장한 서버, 아니면 null. */
  let storing = false;
  const store = async (spec) => {
    if (storing) return null; // 저장하는 중에 또 눌렀다(접속이 둘 생기지 않게)
    storing = true;
    try {
      const saved = await invoke('ssh_saved_save', {
        host: {
          id: stored ? fill.id : null, target: spec.target, port: spec.port || 0, name: spec.name || '', user: spec.user || '',
          password: password.input.value, forget_password: forgetBox.checked,
        },
      });
      password.input.value = '';
      await refreshHosts();
      return saved;
    } catch (err) {
      problem.textContent = String(err);
      return null;
    } finally {
      storing = false;
    }
  };

  const go = make('button', 'ssh-go', '접속');
  go.title = 'Enter';
  // 저장하지 않고 접속: 적은 비밀번호는 이번 접속에만 쓴다(비워 두면 저장한 같은 계정의 비밀번호를 쓰거나 묻는다).
  go.onclick = () => { const spec = read(); if (spec) connect(spec, password.input.value); };
  const keep = make('button', '', '저장하고 접속');
  keep.onclick = async () => { const spec = read(); if (spec && await store(spec)) connect(spec); };
  const only = make('button', '', '저장만');
  only.onclick = async () => {
    const spec = read();
    if (!spec || !await store(spec)) return;
    setStatus(`SSH 서버를 저장했습니다: ${specLabel(spec)}`);
    close();
    showSsh(opts);
  };
  const buttons = make('div', 'ssh-buttons');
  buttons.append(go, keep, only);
  const form = make('div', 'ssh-form');
  form.append(target.row, port.row, user.row, password.row, forget, name.row, problem, buttons);
  form.addEventListener('keydown', (ev) => {
    if (ev.key === 'Enter' && ev.target.tagName === 'INPUT' && ev.target.type !== 'checkbox' && !ev.isComposing) { ev.preventDefault(); go.click(); }
  });

  const serverRow = (spec, note, host) => {
    const row = make('div', 'row');
    const use = make('button', 'row-title', `⇌ ${specLabel(spec)}`);
    if (spec.name || spec.user) use.append(make('span', 'template-summary', accountText(spec)));
    use.title = '접속';
    use.onclick = () => connect(spec);
    row.append(use, make('span', 'row-note', note));
    if (host) {
      const edit = make('button', 'close', '✎');
      edit.title = '편집';
      edit.onclick = () => { close(); showSsh(opts, host); };
      const remove = make('button', 'close', '×');
      remove.title = '목록에서 삭제';
      remove.onclick = async () => {
        if (host.has_password && !confirm(`SSH 서버 "${specLabel(spec)}"을(를) 목록에서 삭제할까요?\n저장한 비밀번호도 함께 삭제합니다.`)) return;
        try { await invoke('ssh_saved_remove', { id: host.id }); } catch (err) { setStatus(String(err)); }
        await refreshHosts();
        close();
        showSsh(opts);
      };
      row.append(edit, remove);
    }
    return row;
  };
  const savedRows = hosts.map((host) => serverRow(specOf(host), host.has_password ? '비밀번호 저장됨' : '', host));
  const configRows = fromConfig
    .filter((host) => host?.name)
    .map((host) => serverRow(
      { target: host.name },
      [host.user && host.hostname ? `${host.user}@${host.hostname}` : host.hostname || host.user, host.port ? `포트 ${host.port}` : '', '~/.ssh/config'].filter(Boolean).join(' · '),
      null,
    ));

  // 가져오기·내보내기: 저장한 SSH 서버를 암호화된 파일(또는 텍스트)과 암호화 토큰으로 옮긴다(conns.js. S3·DB 접속 정보는 따로 옮긴다).
  const io = make('div', 'ssh-buttons ssh-io');
  const importButton = make('button', '', '가져오기…');
  importButton.title = '암호화된 파일(또는 텍스트)과 토큰으로 SSH 서버 가져오기';
  importButton.onclick = async () => {
    close();
    // 가져오기 창이 닫히기 전에 다른 창이 그 자리를 차지했으면(null) 이 창을 다시 열지 않는다.
    if (await importConnections('ssh') === null) return;
    await loaded;
    showSsh(opts);
  };
  const exportButton = make('button', '', '내보내기…');
  exportButton.title = '저장한 SSH 서버를 암호화해 내보내기(파일이나 텍스트)';
  exportButton.onclick = () => { close(); exportConnections('ssh'); };
  io.append(importButton, exportButton);

  const close = openPopup(`SSH 접속${opts.group ? ` — ${api.placeText(opts.group)}` : ''}`, [
    ...(savedRows.length ? [make('div', 'menu-caption', '저장한 서버')] : []),
    ...savedRows,
    ...(configRows.length ? [make('div', 'menu-caption', '~/.ssh/config의 호스트'), ...configRows] : []),
    make('div', 'menu-caption', stored ? '수정해서 접속하거나 저장' : '새로 접속'),
    form,
    make('p', 'note', '사용자 이름과 비밀번호는 선택입니다. 비밀번호는 이 PC의 Windows 계정으로 암호화해 저장합니다.'),
    io,
  ]);
  target.input.focus();
}
