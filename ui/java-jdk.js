// Java 프로젝트의 JDK: 찾은 것과 받을 수 있는 것(Eclipse Temurin)의 목록, 프로젝트마다 고르기, 폴더 등록, 도구 줄의 [JDK 17] 버튼과 알림 띠.
//
// - 자바의 역할은 둘이다. ① 분석 서버(jdtls)를 돌릴 자바(25 이상) ② 프로젝트 JDK(8 이상): 분석의 기준이 되는 라이브러리이자 실행의 JAVA_HOME.
//   무엇을 쓸지는 앱의 java_tools가 정한다(cypher-core의 pick_project_jdk·runtimes). 화면은 고른 것·등록한 폴더·바라는 자바 판을 넘기기만 한다.
// - 여기의 것은 프로젝트의 종류(Maven 등)를 모른다: 바라는 자바 판은 wantedJava(host) 한 곳에서 받고, 모르면 null이다.
// - 알림 띠는 하나다: JDK에 알릴 것이 없으면 data.otherNotice()(톰캣, java-tomcat.js)가 그린다. JDK를 다시 알아보면 data.onJdk()를 부른다.
// - Temurin은 사용자가 버튼을 눌렀을 때만 받는다(한 번에 하나, 앱 전체가 상태를 함께 쓴다).

const JDKS_KEY = 'cypher.java.jdks';         // 등록한 JDK 폴더들(모든 Java 프로젝트의 목록에 나온다)
const CHOSEN_KEY = 'cypher.java.projectJdk'; // 프로젝트(소문자 경로) → 고른 JDK 폴더
const QUIET_KEY = 'cypher.java.jdkQuiet';    // 프로젝트 → 닫은 알림(`바라는 판:쓰는 판`)
const OLD_KEY = 'cypher.java.jdk';           // 0.34.0의 "다른 JDK 고르기"(하나를 모두에 썼다)

export const lowerPath = (path) => String(path || '').replace(/\//g, '\\').replace(/\\+$/, '').toLowerCase();

export function readMap(key) {
  try {
    const value = JSON.parse(localStorage.getItem(key) || '{}');
    return value && typeof value === 'object' && !Array.isArray(value) ? value : {};
  } catch {
    return {};
  }
}
/** 프로젝트마다의 값을 적는다(빈 값이면 지운다). 오래된 것부터 버려 200개까지만 둔다. */
export function writeMap(key, root, value) {
  const map = readMap(key);
  delete map[lowerPath(root)];
  if (value) map[lowerPath(root)] = value;
  const keys = Object.keys(map);
  for (const old of keys.slice(0, Math.max(0, keys.length - 200))) delete map[old];
  try { localStorage.setItem(key, JSON.stringify(map)); } catch { /* 저장 공간 문제는 무시 */ }
}
export const textIn = (key, root) => {
  const value = root ? readMap(key)[lowerPath(root)] : '';
  return typeof value === 'string' ? value : '';
};

/** 등록한 JDK 폴더들. */
export function listedJdks() {
  try {
    const value = JSON.parse(localStorage.getItem(JDKS_KEY) || '[]');
    return Array.isArray(value) ? value.filter((home) => typeof home === 'string' && home).slice(0, 100) : [];
  } catch {
    return [];
  }
}
function setListed(list) {
  try { localStorage.setItem(JDKS_KEY, JSON.stringify(list.slice(0, 100))); } catch { /* 무시 */ }
}
function addListed(home) {
  if (!listedJdks().some((each) => lowerPath(each) === lowerPath(home))) setListed([...listedJdks(), home]);
}
// 0.34.0에서 고른 JDK 하나는 등록한 폴더로 옮긴다(프로젝트마다의 JDK는 자바 판에 맞춰 다시 고른다).
try {
  const old = localStorage.getItem(OLD_KEY);
  if (old) { addListed(old); localStorage.removeItem(OLD_KEY); }
} catch { /* 무시 */ }

/** 프로젝트가 바라는 자바 판(모르면 null). 지금은 앱의 java_project_info가 pom.xml에서 읽은 것이다. */
export const wantedJava = (host) => host.data.info?.java_version ?? null;

// ───────────────────────── 도구 상태 ─────────────────────────

const toolsCache = new Map(); // 물은 것의 글 → { at, promise }
export const forgetTools = () => toolsCache.clear();
/** JDK·jdtls·Maven의 상태(앱의 java_tools). 1분 동안은 앞서 알아본 것을 쓴다. 실패하면 { error }. */
export function javaTools(api, { fresh = false, root = '', want = null } = {}) {
  const args = { root: root || null, want, chosen: textIn(CHOSEN_KEY, root) || null, listed: listedJdks() };
  const key = JSON.stringify(args);
  const known = toolsCache.get(key);
  if (!fresh && known && Date.now() - known.at < 60_000) return known.promise;
  const promise = api.invoke('java_tools', args).catch((err) => ({ error: String(err) }));
  toolsCache.set(key, { at: Date.now(), promise });
  if (toolsCache.size > 50) toolsCache.delete(toolsCache.keys().next().value);
  return promise;
}
/** 이 프로젝트의 도구 상태. */
export const projectTools = (host, { fresh = false } = {}) => javaTools(host.api, { fresh, root: host.root(), want: wantedJava(host) });

// ───────────────────────── Temurin 받기 ─────────────────────────

let installing = null; // { major, percent, promise }
/** 설치하는 중인 JDK의 이름(없으면 빈 글). */
export const jdkInstalling = () => (installing ? `Temurin ${installing.major}` : '');
const watchers = new Map(); // 항목(host) → 상태가 바뀌면 부를 것. 닫힌 항목은 걷는다.
const sweep = () => { for (const host of [...watchers.keys()]) if (host.disposed()) watchers.delete(host); };
const changed = () => { sweep(); for (const watcher of [...watchers.values()]) watcher(); };
/** `JDK 25로`·`JDK 10으로`: 숫자 끝의 받침에 맞춘 조사(영·삼·육은 받침이 있고, 일·칠·팔은 ㄹ). */
export const withRo = (n) => `${n}${/[036]$/.test(String(n)) ? '으로' : '로'}`;
export const megabytes = (size) => `${Math.round(size / 1048576)}MB`;

/** Temurin JDK를 받아 설치한다(사용자가 버튼을 눌렀을 때만). 설치한 폴더를 돌려준다. 다른 판을 받는 중이면 오류. */
export function installTemurin(api, major, onLine = () => {}) {
  if (installing) return installing.major === major ? installing.promise : Promise.reject(`Temurin ${installing.major} 설치가 진행 중입니다. 끝난 뒤에 다시 시도하세요.`);
  const channel = new api.Channel();
  const state = { major, percent: '', promise: null };
  channel.onmessage = (line) => {
    const percent = /\((\d+%)\)/.exec(String(line))?.[1];
    state.percent = percent || (/^압축을 푸는 중/.test(line) ? '압축 해제 중' : state.percent);
    onLine(String(line));
    changed();
  };
  installing = state;
  state.promise = api.invoke('java_install', { what: `temurin-${major}`, onOutput: channel })
    .finally(() => { installing = null; forgetTools(); changed(); });
  changed();
  return state.promise;
}
const cancelInstall = (api) => api.invoke('java_jdk_cancel').catch(() => {});

/** 받을 Temurin: 바라는 판이 표에 있으면 그것, near면 없을 때 그보다 높은 것 가운데 가장 낮은 것. 없으면 null. */
function temurinFor(tools, want, near = false) {
  const rows = tools?.temurin || [];
  return rows.find((row) => row.major === want) || (near ? rows.find((row) => row.major > (want || 0)) : null) || null;
}

// ───────────────────────── 고르기 ─────────────────────────

/**
 * 도구 상태를 다시 알아보고 버튼·띠를 그린다. restart면 떠 있는 분석 서버에 준 것과 달라졌을 때 서버를 다시 띄운다
 * ('project': 프로젝트 JDK가 달라졌을 때만. 상관없는 판을 받았다고 모든 프로젝트의 서버를 다시 띄우지 않는다).
 */
export async function refreshJdk(host, { fresh = false, restart = false } = {}) {
  const token = (host.data.jdkToken = (host.data.jdkToken || 0) + 1);
  const tools = await projectTools(host, { fresh });
  if (host.disposed() || token !== host.data.jdkToken) return;
  if (!tools.error) host.data.tools = tools;
  paintJdk(host);
  host.data.onJdk?.();
  // 다시 띄우면 톰캣(API jar)도 그때 다시 정한다: 톰캣 때문에 한 번 더 띄우지 않게 비워 둔다.
  // 다시 띄운다: 앱이 실행 환경이 바뀐 것을 보고 분석 자료를 새로 만든다(저장된 자료에는 옛 JDK가 붙어 있다).
  // 분석 서버를 돌릴 자바가 없어 띄우지 못했는데 이제 생겼으면(어디서 갖췄든) 띄운다.
  if (!tools.error && tools.server && /^자바:/.test(host.startError())) { host.restartServer(); return; }
  const [was, now] = [host.data.launched, launchKey(tools)];
  if (tools.error || !restart || !host.client() || !was || was === now) return;
  if (restart === 'project' && JSON.parse(was)[0] === (tools.project?.home || '')) return;
  host.closeVirtual();
  host.data.launched = now; // 연달아 불려도 한 번만 띄운다
  host.data.launchedTomcat = null;
  host.restartServer();
}
/** 분석 서버를 띄울 때 준 JDK 사정(달라졌는지 견준다). */
export const launchKey = (tools) => JSON.stringify([tools.project?.home || '', tools.runtimes || []]);

async function choose(host, home, note) {
  writeMap(CHOSEN_KEY, host.root(), home);
  await refreshJdk(host, { fresh: true, restart: true });
  const now = host.data.tools?.project;
  host.setStatus(note || (now ? `프로젝트 JDK: 자바 ${now.version} (${now.home}). 다음 실행부터 이 JDK를 사용합니다.` : '프로젝트 JDK가 없습니다.'));
}

/** Temurin을 받아 이 프로젝트의 JDK로 쓴다. 설치해 이 프로젝트에 골랐으면 참(빈 화면에서 받았거나 받는 동안 다른 프로젝트를 열었으면 고르지 않는다). */
export async function installForProject(host, major, onLine = () => {}) {
  const root = host.root();
  // 빈 화면에는 진행을 보일 버튼·알림 띠가 없다: 상태 줄에 적는다.
  const tell = root ? onLine : (line) => { if (!host.disposed()) host.setStatus(`Temurin ${major}: ${line}`); onLine(line); };
  try {
    const home = await installTemurin(host.api, major, tell);
    if (host.disposed()) return false;
    const done = `Temurin ${major} 설치를 마쳤습니다: ${home}`;
    if (!root || host.root() !== root) { host.setStatus(done); return false; }
    // 바라는 판이면 자동으로 골라진다. 다른 판이면 이 프로젝트에 고른 것으로 적는다.
    const same = major === wantedJava(host);
    await choose(host, same ? '' : home, same ? done : `${done}. 이 프로젝트의 JDK로 씁니다.`);
    return true;
  } catch (err) {
    host.setStatus(`Temurin ${major}: ${err}`);
    onLine(String(err));
    return false;
  }
}

/** JDK 폴더를 골라 등록한다(모든 Java 프로젝트의 목록에 나온다). 프로젝트가 열려 있으면 그 프로젝트의 JDK로 쓴다. */
async function addFolder(host, done) {
  const picked = await host.invoke('pick_folder', { start: listedJdks().at(-1) || '', title: 'JDK 폴더(bin\\javac.exe가 있는 폴더)' }).catch(() => null);
  if (picked) await registerJdk(host, picked);
  done?.();
}
export async function registerJdk(host, path) {
  let jdk;
  try { jdk = await host.invoke('java_jdk_check', { path }); } catch (err) { host.setStatus(String(err)); return false; }
  addListed(jdk.home);
  forgetTools();
  if (host.root()) await choose(host, jdk.home);
  else host.setStatus(`JDK 폴더를 추가했습니다: 자바 ${jdk.version} (${jdk.home})`);
  changed();
  return true;
}

async function removeJdk(host, jdk, done) {
  if (!confirm(`Cypher가 설치한 JDK를 삭제할까요?\n\n자바 ${jdk.version}\n${jdk.home}\n\n필요하면 다시 설치할 수 있습니다.`)) return;
  try {
    await host.invoke('java_jdk_remove', { home: jdk.home });
    host.setStatus(`삭제했습니다: 자바 ${jdk.version}`);
  } catch (err) {
    host.setStatus(String(err));
  }
  forgetTools();
  changed();
  done?.();
}

const SOURCE = { listed: '추가한 폴더', JAVA_HOME: 'JAVA_HOME', PATH: 'PATH', found: '설치된 JDK', cypher: 'Cypher가 설치한 Temurin' };
export const jdkLine = (jdk) => `${jdk.compiler ? 'JDK' : 'JRE'} ${jdk.major} (${jdk.version}) — ${SOURCE[jdk.source] || jdk.source}`;

/** JDK 목록: 고르기, 없는 판의 Temurin 설치, 폴더 추가, 정리. ev는 누른 자리. done은 목록이 바뀐 뒤 부를 것. */
export async function showJdkMenu(host, ev, done) {
  const at = { clientX: ev.clientX, clientY: ev.clientY };
  const root = host.root();
  const tools = await projectTools(host, { fresh: true });
  if (tools.error) { host.setStatus(`JDK를 확인하지 못했습니다: ${tools.error}`); return; }
  if (root && !host.disposed()) { host.data.tools = tools; paintJdk(host); }
  const want = wantedJava(host);
  const chosen = lowerPath(textIn(CHOSEN_KEY, root));
  const jdks = tools.jdks.filter((jdk) => jdk.compiler && jdk.major >= 8).sort((a, b) => a.major - b.major);
  const items = [];
  if (root) {
    items.push({ caption: `프로젝트 JDK${want ? ` (프로젝트의 자바 버전: ${want})` : ''}` });
    items.push({ label: `${chosen ? '　' : '✓ '}자동 선택${!chosen && tools.project ? ` (JDK ${tools.project.major})` : ''}`, action: () => choose(host, '') });
    for (const jdk of jdks) {
      items.push({ label: `${chosen && lowerPath(jdk.home) === chosen ? '✓ ' : '　'}${jdkLine(jdk)}`, action: () => choose(host, jdk.home) });
    }
  } else {
    items.push({ caption: jdks.length ? '찾은 JDK' : '찾은 JDK 없음' });
    for (const jdk of jdks) items.push({ label: jdkLine(jdk), disabled: true, action: () => {} });
  }
  if (installing) {
    items.push({ caption: `Temurin ${installing.major} 설치 중 ${installing.percent}` }, { label: '설치 취소', action: () => cancelInstall(host.api) });
  } else {
    const missing = tools.temurin.filter((row) => !jdks.some((jdk) => jdk.major === row.major));
    if (missing.length) items.push({ caption: 'Eclipse Temurin (adoptium.net)' });
    for (const row of missing) items.push({ label: `Temurin ${row.major} 설치 (${megabytes(row.size)})`, action: () => installForProject(host, row.major).then(() => done?.()) });
  }
  items.push({ caption: '관리' }, { label: 'JDK 폴더 추가…', action: () => addFolder(host, done) });
  for (const home of listedJdks()) items.push({ label: `목록에서 제거: ${home}`, action: () => { setListed(listedJdks().filter((each) => lowerPath(each) !== lowerPath(home))); forgetTools(); changed(); done?.(); } });
  for (const jdk of jdks.filter((each) => each.source === 'cypher')) items.push({ label: `삭제: Temurin ${jdk.major} (${jdk.version})`, action: () => removeJdk(host, jdk, done) });
  host.api.showMenu(at, items);
}

// ───────────────────────── 도구 줄의 버튼과 알림 띠 ─────────────────────────

/** 도구 줄에 둘 버튼(프로젝트를 열면 [JDK 17]). */
export function jdkButton(host) {
  const node = host.button('JDK', '', (ev) => showJdkMenu(host, ev), 'java-jdk');
  host.data.jdkNode = node;
  sweep();
  // 받기가 끝났거나 목록이 바뀌었다: 이 프로젝트의 JDK도 다시 알아본다(분석과 실행의 JDK가 어긋나지 않게 서버도 맞춘다).
  watchers.set(host, () => { if (host.root()) { if (installing) paintJdk(host); else refreshJdk(host, { restart: 'project' }); } });
  return node;
}

function paintJdk(host) {
  const tools = host.data.tools;
  const node = host.data.jdkNode;
  if (!tools || !node) return;
  const jdk = tools.project;
  const want = wantedJava(host);
  node.textContent = installing ? `Temurin ${installing.major} ${installing.percent || '다운로드 중'}` : jdk ? `JDK ${jdk.major}` : 'JDK 없음';
  node.title = [
    jdk ? `프로젝트 JDK: 자바 ${jdk.version}\n${jdk.home}` : '프로젝트 JDK가 없습니다.',
    want ? `프로젝트의 자바 버전: ${want}` : '프로젝트의 자바 버전: 알 수 없음',
    tools.server ? `분석 서버용 자바: ${tools.server.version}\n${tools.server.home}` : `분석 서버용 자바(${tools.server_min} 이상): 없음`,
    '누르면 JDK 목록을 엽니다',
  ].join('\n\n');
  node.classList.toggle('has-error', !jdk || !!(want && jdk.major < want));
  paintNotice(host, tools);
}

/** 알림 띠를 다시 그린다(JDK에 알릴 것이 먼저). */
export const repaintNotice = (host) => { if (host.data.tools && !host.disposed()) paintNotice(host, host.data.tools); };

function paintNotice(host, tools) {
  const root = host.root();
  const want = wantedJava(host);
  const jdk = tools.project;
  const chosen = textIn(CHOSEN_KEY, root);
  if (installing) {
    host.notice(`Temurin ${installing.major} JDK를 다운로드해 설치하는 중입니다. ${installing.percent}`, [['취소', '설치를 취소합니다', () => cancelInstall(host.api)]], { keep: true });
    return;
  }
  let text = '';
  if (tools.chosen_problem) text = tools.chosen_problem;
  else if (!jdk) text = `${want ? `이 프로젝트는 자바 ${want}입니다. ` : ''}JDK를 찾지 못했습니다. 실행하려면 JDK가 필요합니다.`;
  else if (want && jdk.major < want) text = `이 프로젝트는 자바 ${want}입니다. 지금 쓰는 JDK ${withRo(jdk.major)}는 분석이 맞지 않고 실행이 실패할 수 있습니다.`;
  // 사용자가 일부러 고른 JDK면 더 높은 것은 알리지 않는다.
  else if (want && want >= 8 && jdk.major > want && !chosen) text = `이 프로젝트는 자바 ${want}입니다. 지금은 JDK ${withRo(jdk.major)} 분석·실행합니다.`;
  if (want > tools.known_java) text = `${text}${text ? ' ' : ''}분석 서버는 자바 ${tools.known_java}까지만 지원합니다.`;
  const key = `${want || 0}:${jdk?.major || 0}`;
  if (!text || (!tools.chosen_problem && textIn(QUIET_KEY, root) === key)) {
    if (!host.data.otherNotice?.()) host.notice('', []);
    return;
  }
  const buttons = [];
  const same = want && tools.jdks.some((each) => each.compiler && each.major === want);
  // 권할 것: 같은 판. JDK가 모자라거나 없으면 표에 있는 더 높은 판이라도. 판을 모르면 분석 서버도 함께 돌릴 수 있는 판.
  const row = same ? null : temurinFor(tools, want || tools.server_min, !jdk || jdk.major < want);
  if (row) buttons.push([`Temurin ${row.major} 설치`, `adoptium.net의 Eclipse Temurin ${row.version} JDK(${megabytes(row.size)})를 GitHub에서 다운로드해 SHA-256을 확인한 뒤 Cypher 폴더에 설치하고, 이 프로젝트의 JDK로 씁니다`, () => installForProject(host, row.major)]);
  buttons.push(['JDK 선택…', '찾은 JDK 목록에서 선택합니다', (ev) => showJdkMenu(host, ev)]);
  buttons.push(['닫기', '이 프로젝트에서는 다시 알리지 않습니다', () => { if (tools.chosen_problem) writeMap(CHOSEN_KEY, root, ''); else writeMap(QUIET_KEY, root, key); refreshJdk(host, { restart: 'project' }); }]);
  host.notice(text, buttons);
}
