// Java 웹 프로젝트의 톰캣: 찾은 것과 받을 수 있는 것의 목록, 프로젝트마다 고르기, 폴더 등록, 도구 줄의 [톰캣 9] 버튼과 알림,
// "톰캣에서 실행" 구성(포트·컨텍스트 경로), JSP 오류의 위치. JDK(java-jdk.js)와 같은 방식이다.
//
// - 무엇을 쓸지는 앱의 java_tomcats가 정한다(cypher-core의 pick_tomcat: javax면 9까지, jakarta면 10.1부터, 프로젝트 JDK가 돌릴 수 있는 것).
//   화면은 고른 것·등록한 폴더를 넘기기만 한다. 톰캣은 사용자가 버튼을 눌렀을 때만 받는다.
// - 톰캣에 올릴 수 있는 것은 java_project_info의 wars: [{ module, name, context }]. Spring Boot의 war는 들지 않는다(spring-boot:run).
// - Maven이 아닌 웹 프로젝트는 고른 톰캣의 API jar로 분석·컴파일한다. 톰캣을 바꾸면 분석 서버를 다시 띄운다.
// - 실행은 java_tomcat_start(java_tomcat.rs): 만들기에 실패하면 톰캣은 뜨지 않는다. 연결은 이 컴퓨터(127.0.0.1)에만 연다.

import { lowerPath, megabytes, readMap, repaintNotice, textIn, withRo, writeMap } from './java-jdk.js';
import { argsLine, splitArgs } from './rust-run.js';

const LISTED_KEY = 'cypher.java.tomcats';          // 등록한 톰캣 폴더들(모든 Java 프로젝트의 목록에 나온다)
const CHOSEN_KEY = 'cypher.java.projectTomcat';    // 프로젝트(소문자 경로) → 고른 톰캣 폴더
const QUIET_KEY = 'cypher.java.tomcatQuiet';       // 프로젝트 → 닫은 알림의 글
const RUN_KEY = 'cypher.java.tomcatRun';           // 프로젝트 → { port, options, contexts: { 모듈: 경로 } }
const DEFAULT_PORT = '8080';

const wars = (host) => (Array.isArray(host.data.info?.wars) ? host.data.info.wars : []);
const isMaven = (host) => host.data.info?.kind === 'maven';
/** 톰캣을 쓰는 프로젝트인지: 톰캣에 올릴 것이 있거나, 분석에 서블릿 API가 있어야 하는 웹 프로젝트. */
const usesTomcat = (host) => !!host.root() && (wars(host).length > 0 || (!!host.data.info?.web && !isMaven(host)));

function listed() {
  try {
    const value = JSON.parse(localStorage.getItem(LISTED_KEY) || '[]');
    return Array.isArray(value) ? value.filter((home) => typeof home === 'string' && home).slice(0, 100) : [];
  } catch {
    return [];
  }
}
function setListed(list) {
  try { localStorage.setItem(LISTED_KEY, JSON.stringify(list.slice(0, 100))); } catch { /* 무시 */ }
}

// ───────────────────────── 상태 ─────────────────────────

const cache = new Map(); // 물은 것의 글 → { at, promise }
/** 이 프로젝트의 톰캣(앱의 java_tomcats). 1분 동안은 앞서 알아본 것을 쓴다. 실패하면 { error }. */
function projectTomcats(host, { fresh = false } = {}) {
  const root = host.root();
  const args = { root, jdk: host.data.tools?.project?.major ?? null, chosen: textIn(CHOSEN_KEY, root) || null, listed: listed() };
  const key = JSON.stringify(args);
  const known = cache.get(key);
  if (!fresh && known && Date.now() - known.at < 60_000) return known.promise;
  const promise = host.invoke('java_tomcats', args).catch((err) => ({ error: String(err), list: [], releases: [] }));
  cache.set(key, { at: Date.now(), promise });
  if (cache.size > 50) cache.delete(cache.keys().next().value);
  return promise;
}
/** 이 프로젝트가 쓸 톰캣(없으면 null). JDK가 정해진 뒤에 부른다(host.data.tools). */
async function pickedTomcat(host) {
  if (!usesTomcat(host)) return null;
  return (await projectTomcats(host)).picked || null;
}
/** 분석·컴파일에 API jar를 줄 톰캣의 폴더(Maven 프로젝트는 pom의 의존성을 쓰므로 빈 글). */
export const libraryTomcat = async (host) => (isMaven(host) ? '' : (await pickedTomcat(host))?.home || '');

let installing = null; // { major, name, percent, promise }
/** 설치하는 중인 톰캣의 이름(없으면 빈 글). */
export const tomcatInstalling = () => (installing ? `Tomcat ${installing.name}` : '');
const watchers = new Map(); // 항목(host) → 상태가 바뀌면 부를 것. 닫힌 항목은 걷는다.
const sweep = () => { for (const host of [...watchers.keys()]) if (host.disposed()) watchers.delete(host); };
const changed = () => { sweep(); for (const watcher of [...watchers.values()]) watcher(); };

/** 톰캣을 받아 설치한다(사용자가 버튼을 눌렀을 때만). 설치한 폴더를 돌려준다. 다른 판을 받는 중이면 오류. */
function installTomcat(api, row, onLine = () => {}) {
  if (installing) return installing.major === row.major ? installing.promise : Promise.reject(`Tomcat ${installing.name} 설치가 진행 중입니다. 끝난 뒤에 다시 시도하세요.`);
  const channel = new api.Channel();
  const state = { major: row.major, name: row.name, percent: '', promise: null };
  channel.onmessage = (line) => {
    const percent = /\((\d+%)\)/.exec(String(line))?.[1];
    state.percent = percent || (/^압축을 푸는 중/.test(line) ? '압축 해제 중' : state.percent);
    onLine(String(line));
    changed();
  };
  installing = state;
  state.promise = api.invoke('java_install', { what: `tomcat-${row.major}`, onOutput: channel })
    .finally(() => { installing = null; cache.clear(); changed(); });
  changed();
  return state.promise;
}

/** 톰캣을 다시 알아보고 버튼·알림을 그린다. 떠 있는 분석 서버에 준 것과 달라졌으면 서버를 다시 띄운다. */
export async function refreshTomcat(host, { fresh = false } = {}) {
  if (!usesTomcat(host)) { host.data.tomcats = null; paint(host); return; }
  const token = (host.data.tomcatToken = (host.data.tomcatToken || 0) + 1);
  const found = await projectTomcats(host, { fresh });
  if (host.disposed() || token !== host.data.tomcatToken) return;
  host.data.tomcats = found;
  paint(host);
  repaintNotice(host);
  const now = isMaven(host) ? '' : found.picked?.home || '';
  if (found.error || host.data.launchedTomcat == null || host.data.launchedTomcat === now || !host.client()) return;
  host.closeVirtual();
  host.data.launchedTomcat = now; // 연달아 불려도 한 번만 띄운다
  host.restartServer();
}

async function choose(host, home, note) {
  writeMap(CHOSEN_KEY, host.root(), home);
  await refreshTomcat(host, { fresh: true });
  const now = host.data.tomcats?.picked;
  host.setStatus(note || (now ? `톰캣: ${now.version} (${now.home}). ${now.problem || '다음 실행부터 이 톰캣을 사용합니다.'}` : '이 프로젝트에 맞는 톰캣이 없습니다.'));
}

/** 톰캣을 받아 이 프로젝트에 쓴다. 설치해 이 프로젝트에 골랐으면 참(받는 동안 다른 프로젝트를 열었으면 고르지 않는다). */
async function installForProject(host, row, onLine = () => {}) {
  const root = host.root();
  try {
    const home = await installTomcat(host.api, row, onLine);
    if (host.disposed()) return false;
    if (!root || host.root() !== root) { host.setStatus(`Tomcat ${row.version} 설치를 마쳤습니다: ${home}`); return false; }
    // 자동으로 골라지면 그대로 두고, 아니면 이 프로젝트에 고른 것으로 적는다.
    writeMap(CHOSEN_KEY, host.root(), '');
    const auto = (await projectTomcats(host, { fresh: true })).picked;
    await choose(host, lowerPath(auto?.home) === lowerPath(home) ? '' : home, `Tomcat ${row.version} 설치를 마쳤습니다: ${home}`);
    return true;
  } catch (err) {
    host.setStatus(`Tomcat ${row.name}: ${err}`);
    onLine(String(err));
    return false;
  }
}

async function addFolder(host) {
  const picked = await host.invoke('pick_folder', { start: listed().at(-1) || '', title: '톰캣 폴더(bin\\bootstrap.jar가 있는 폴더)' }).catch(() => null);
  if (picked) await registerTomcat(host, picked);
}
/** 톰캣 폴더를 등록하고(모든 Java 프로젝트의 목록에 나온다) 이 프로젝트에 쓴다. */
export async function registerTomcat(host, path) {
  let one;
  try { one = await host.invoke('java_tomcat_check', { path }); } catch (err) { host.setStatus(String(err)); return false; }
  if (!listed().some((each) => lowerPath(each) === lowerPath(one.home))) setListed([...listed(), one.home]);
  cache.clear();
  await choose(host, one.home);
  changed();
  return true;
}

async function removeTomcat(host, one) {
  if (!confirm(`Cypher가 설치한 톰캣을 삭제할까요?\n\nTomcat ${one.version}\n${one.home}\n\n필요하면 다시 설치할 수 있습니다.`)) return;
  try {
    await host.invoke('java_tomcat_remove', { home: one.home });
    host.setStatus(`삭제했습니다: Tomcat ${one.version}`);
  } catch (err) {
    host.setStatus(String(err));
  }
  cache.clear();
  changed();
}

// ───────────────────────── 도구 줄의 버튼과 알림 ─────────────────────────

const SOURCE = { listed: '추가한 폴더', CATALINA_HOME: 'CATALINA_HOME', found: '설치된 톰캣', cypher: 'Cypher가 설치한 톰캣' };
const API = { javax: 'javax.servlet', jakarta: 'jakarta.servlet' };

async function showTomcatMenu(host, ev) {
  const at = { clientX: ev.clientX, clientY: ev.clientY };
  const found = await projectTomcats(host, { fresh: true });
  if (host.disposed()) return;
  if (found.error) { host.setStatus(`톰캣을 확인하지 못했습니다: ${found.error}`); return; }
  host.data.tomcats = found;
  paint(host);
  const root = host.root();
  const chosen = lowerPath(textIn(CHOSEN_KEY, root));
  const list = [...found.list].sort((a, b) => a.version.localeCompare(b.version, 'en', { numeric: true }));
  const auto = !chosen && found.picked ? ` (Tomcat ${found.picked.version})` : '';
  const items = [{ caption: `톰캣${found.api ? ` (프로젝트: ${API[found.api]})` : ''}` }, { label: `${chosen ? '　' : '✓ '}자동 선택${auto}`, action: () => choose(host, '') }];
  for (const one of list) {
    items.push({ label: `${chosen && lowerPath(one.home) === chosen ? '✓ ' : '　'}Tomcat ${one.version} — ${SOURCE[one.source] || one.source}${one.problem ? ' · 맞지 않음' : ''}`, action: () => choose(host, one.home) });
  }
  const missing = found.releases.filter((row) => !list.some((one) => one.name === row.name));
  if (installing) items.push({ caption: `Tomcat ${installing.name} 설치 중 ${installing.percent}` });
  else if (missing.length) {
    items.push({ caption: 'Apache Tomcat (repo.maven.apache.org)' });
    for (const row of missing) items.push({ label: `Tomcat ${row.name} 설치 (${megabytes(row.size)})${row.problem ? ' · 맞지 않음' : ''}`, action: () => installForProject(host, row) });
  }
  if (wars(host).length) {
    const options = settings(host).options;
    items.push({ caption: '실행' }, { label: `자바 옵션…${options ? `  ${options.slice(0, 60)}` : ''}`, action: () => askOptions(host) });
  }
  items.push({ caption: '관리' }, { label: '톰캣 폴더 추가…', action: () => addFolder(host) });
  for (const home of listed()) items.push({ label: `목록에서 제거: ${home}`, action: () => { setListed(listed().filter((each) => lowerPath(each) !== lowerPath(home))); cache.clear(); changed(); } });
  for (const one of list.filter((each) => each.source === 'cypher')) items.push({ label: `삭제: Tomcat ${one.version}`, action: () => removeTomcat(host, one) });
  host.api.showMenu(at, items);
}

/** 도구 줄에 둘 버튼(웹 프로젝트를 열면 [톰캣 9]). 웹 프로젝트가 아니면 숨는다. */
export function tomcatButton(host) {
  const node = host.button('톰캣', '', (ev) => showTomcatMenu(host, ev), 'java-tomcat');
  node.hidden = true;
  host.data.tomcatNode = node;
  sweep();
  watchers.set(host, () => { if (host.root()) { if (installing) { paint(host); repaintNotice(host); } else refreshTomcat(host); } });
  return node;
}

function paint(host) {
  const node = host.data.tomcatNode;
  if (!node) return;
  const found = host.data.tomcats;
  node.hidden = !usesTomcat(host) || !found;
  if (node.hidden) return;
  const one = found.picked;
  node.textContent = installing ? `Tomcat ${installing.name} ${installing.percent || '다운로드 중'}` : one ? `톰캣 ${one.name}` : '톰캣 없음';
  node.title = [
    one ? `톰캣 ${one.version}\n${one.home}` : found.error || '이 프로젝트에 맞는 톰캣이 없습니다.',
    one?.problem || '',
    found.api ? `프로젝트의 서블릿 API: ${API[found.api]}` : '',
    '누르면 톰캣 목록을 엽니다',
  ].filter(Boolean).join('\n\n');
  node.classList.toggle('has-error', !one || !!one.problem);
}

/** 알림 띠에 톰캣의 일을 그린다. 알릴 것이 없으면 거짓(JDK에 알릴 것이 없을 때 java-jdk.js가 부른다). */
export function tomcatNotice(host) {
  const found = host.data.tomcats;
  if (!usesTomcat(host) || !found || found.error) return false;
  const root = host.root();
  if (installing) { host.notice(`Tomcat ${installing.name}을(를) 다운로드해 설치하는 중입니다. ${installing.percent}`, []); return true; }
  const one = found.picked;
  const usable = found.releases.filter((row) => !row.problem);
  const row = one ? null : usable.find((each) => each.major === found.suggest) || usable[0] || null;
  let text = '';
  if (found.chosen_problem) text = found.chosen_problem;
  else if (one) text = one.problem || '';
  else {
    const what = isMaven(host) ? '실행하려면 톰캣이 필요합니다.' : '서블릿을 쓰는 코드의 분석과 실행에 톰캣이 필요합니다.';
    text = `${found.list.length ? '이 프로젝트에 맞는 톰캣이 없습니다.' : '톰캣을 찾지 못했습니다.'} ${row ? what : found.releases.find((each) => each.major === found.suggest)?.problem || what}`;
  }
  if (!text || (!found.chosen_problem && textIn(QUIET_KEY, root) === text)) return false;
  const buttons = [];
  if (row) buttons.push([`Tomcat ${row.name} 설치`, `repo.maven.apache.org에서 Apache Tomcat ${row.version}(${megabytes(row.size)})을 다운로드해 SHA-512를 확인한 뒤 Cypher 폴더에 설치합니다`, () => installForProject(host, row)]);
  buttons.push(['톰캣 선택…', '찾은 톰캣 목록에서 선택하거나 폴더를 추가합니다', (ev) => showTomcatMenu(host, ev)]);
  buttons.push(['닫기', '이 프로젝트에서는 다시 알리지 않습니다', () => {
    if (found.chosen_problem) writeMap(CHOSEN_KEY, root, ''); else writeMap(QUIET_KEY, root, text);
    refreshTomcat(host);
  }]);
  host.notice(text, buttons);
  return true;
}

// ───────────────────────── 실행 설정(포트·컨텍스트 경로) ─────────────────────────

/** 이 프로젝트에 적어 둔 것: { port, options, contexts }. 모두 사용자가 적은 글 그대로다(쓸 때 검사한다). */
function settings(host) {
  const value = readMap(RUN_KEY)[lowerPath(host.root())];
  const text = (v) => (typeof v === 'string' ? v.slice(0, 2000) : '');
  const contexts = value?.contexts && typeof value.contexts === 'object' ? value.contexts : {};
  return { port: text(value?.port) || DEFAULT_PORT, options: text(value?.options), contexts };
}
const save = (host, change) => writeMap(RUN_KEY, host.root(), { ...settings(host), ...change });
const contextOf = (host, war) => { const own = settings(host).contexts[war.module]; return typeof own === 'string' ? own : war.context; };

async function askOptions(host) {
  const maven = isMaven(host);
  const text = await host.api.ask(`톰캣을 실행할 때 쓸 자바 옵션${maven ? ' (Maven 프로필은 -P이름)' : ''}`, '예: -Xmx1g -Dspring.profiles.active=local', settings(host).options);
  if (text == null || host.disposed()) return;
  save(host, { options: text });
  host.setStatus(text ? `다음 실행부터 적용됩니다: ${text}` : '자바 옵션을 비웠습니다.');
}

/** 도구 줄의 포트·컨텍스트 칸. show(war)로 그 모듈의 값을 보인다. */
function runFields(host) {
  const node = host.make('span', 'java-run-fields');
  const field = (cls, tip, label, onInput) => {
    const input = host.make('input', `rust-run-args ${cls}`);
    Object.assign(input, { title: tip, spellcheck: false, autocomplete: 'off', maxLength: 100 });
    input.setAttribute('aria-label', label);
    input.addEventListener('input', () => onInput(input.value.trim()));
    // 한글 조합 중의 Enter는 글자를 확정하는 것이다(실행하지 않는다).
    input.addEventListener('keydown', (ev) => {
      if (ev.key !== 'Enter' || ev.isComposing || ev.keyCode === 229) return;
      ev.preventDefault();
      ev.stopPropagation();
      input.dispatchEvent(new CustomEvent('rust-run-start', { bubbles: true }));
    });
    return input;
  };
  let war = null;
  const port = field('java-run-port', '포트. 이 PC에서만 접속됩니다(127.0.0.1)', '포트', (value) => save(host, { port: value }));
  port.addEventListener('blur', () => { if (!port.value.trim()) port.value = settings(host).port; }); // 비우면 기본 포트로 돌아간다
  const context = field('java-run-context', '컨텍스트 경로(주소에서 포트 뒤에 오는 것). 예: /shop, 루트는 /', '컨텍스트 경로', (value) => { if (war) save(host, { contexts: { ...settings(host).contexts, [war.module]: value } }); });
  node.append(host.make('span', 'rust-dim', '포트'), port, host.make('span', 'rust-dim', '경로'), context);
  return {
    node,
    show(next) {
      war = next;
      if (document.activeElement !== port) port.value = settings(host).port;
      if (document.activeElement !== context) context.value = contextOf(host, next);
      return node;
    },
  };
}

// ───────────────────────── 실행 꼴 ─────────────────────────

// 톰캣이 다 뜬 것. 뜨지 못했을 때도 `Catalina.start`가 적히므로 걸린 시간 `[1,234]`까지 본다(출력이 화면 너비에서 꺾여도 되게 사이의 글은 가리지 않는다).
const READY = /Catalina\.start\s[^[\]]{1,200}\[[\d,.\s]+\]/;
// 톰캣은 떴지만 앱이 뜨지 못한 것.
const BROKEN = /StandardContext\.startInternal\s[\s\S]{0,400}?(?:startup failed|시작이 실패)/;

// JSP의 위치: 톰캣의 글은 자바의 언어를 따른다(한국어·영어).
const JSP = [
  { re: /JSP 파일 \[(\/[^\]\r\n]{1,300})\]의 \[(\d+)\] 행/d, path: 1, line: 2 },
  { re: /at line: \[(\d+)\] in the jsp file: \[(\/[^\]\r\n]{1,300})\]/d, path: 2, line: 1 },
  { re: /(\/[^\s()[\]:*?"<>|]{1,300}) \((?:행|line): \[(\d+)\], (?:열|column): \[(\d+)\]\)/d, path: 1, line: 2, col: 3 },
  { re: /행 \[(\d+)\]에서 \[(\/[^\]\r\n]{1,300})\]/d, path: 2, line: 1 },
  { re: /processing \[(\/[^\]\r\n]{1,300})\] at line \[(\d+)\]/d, path: 1, line: 2 },
];

/** 출력의 한 줄에서 JSP의 위치. */
export function findJsp(text) {
  for (const { re, path, line, col } of JSP) {
    const m = re.exec(text);
    if (!m?.indices) continue;
    const spots = m.indices.slice(1).filter(Boolean);
    const number = Number(m[line]);
    if (number > 0) return [{ start: Math.min(...spots.map((s) => s[0])), end: Math.max(...spots.map((s) => s[1])), kind: 'jsp', path: m[path], line: number, col: col ? Number(m[col]) : 1 }];
  }
  return [];
}

/**
 * [출력] 창에 넘길 꼴(Maven이나 순수 자바·Eclipse의 것)에 "톰캣에서 실행"을 더한다. 웹 프로젝트가 아니면 달라지는 것이 없다.
 * deps는 mavenSpec과 같다.
 */
export function withTomcat(host, deps, spec) {
  let web = '', copies = [];
  let fields = null;
  const idOf = (war) => (war.module ? `tomcat:${war.module}` : 'tomcat');

  async function plan(war) {
    const { port: portText, options: optionText } = settings(host);
    const port = /^\d{1,5}$/.test(portText) ? Number(portText) : 0;
    if (port < 1 || port > 65535) return { error: `포트는 1~65535의 숫자입니다: ${portText}` };
    let use = port;
    const state = await host.invoke('java_tomcat_port', { port }).catch(() => null);
    if (state?.problem) {
      if (!state.next) return { error: `포트 ${port}: ${state.problem}. 다른 포트를 입력하세요.` };
      if (!confirm(`포트 ${port}: ${state.problem}.\n\n포트 ${withRo(state.next)} 실행할까요?`)) return { error: `포트 ${port}: ${state.problem}. 실행하지 않았습니다.` };
      use = state.next;
      save(host, { port: String(use) });
      host.setStatus(`포트를 ${withRo(use)} 바꿨습니다(${port}: ${state.problem}).`);
    }
    const one = await pickedTomcat(host);
    const context = contextOf(host, war);
    const path = context.replace(/^\/+|\/+$/g, '');
    const url = `http://localhost:${use}/${path ? `${encodeURI(path)}/` : ''}`;
    const options = splitArgs(optionText, /^$/);
    return {
      title: `톰캣 :${use}/${path}`,
      line: `톰캣 ${one?.version || ''}${options.length ? ` ${argsLine(options)}` : ''}`.trim(),
      args: options, cwd: '', env: null, url, ready: READY, broken: BROKEN,
      brokenText: '톰캣은 시작되었지만 앱을 시작하지 못했습니다. [출력]의 오류를 보세요.',
      tomcat: { port: use, context, module: war.module },
    };
  }

  const presets = () => wars(host).map((war, _, all) => ({
    id: idOf(war),
    label: '톰캣에서 실행',
    text: all.length > 1 ? `톰캣에서 실행 · ${war.name || war.module}` : '톰캣에서 실행',
    controls: () => (fields ??= runFields(host)).show(war),
    plan: () => plan(war),
  }));

  return Object.create(spec, {
    presets: { get: () => [...presets(), ...spec.presets] },
    /** 사용자가 고르기 전의 구성. */
    initial: { get: () => (wars(host).length ? idOf(wars(host)[0]) : 'run') },
    start: {
      value: async (invoke, base, given) => {
        if (!given?.tomcat) { copies = []; return spec.start(invoke, base, given); }
        const jdk = await deps.jdk();
        const started = await invoke('java_tomcat_start', {
          root: base.root, jdk: jdk || null, tomcat: (await pickedTomcat(host))?.home || null, ...given.tomcat,
          options: base.args, cols: base.cols, rows: base.rows, onOutput: base.onOutput,
        });
        web = started.web || '';
        copies = Array.isArray(started.copies) ? started.copies : [];
        const old = Array.isArray(started.orphans) ? started.orphans : [];
        given.failText = old.length ? `WEB-INF\\classes에 이 프로젝트에 소스가 없는 클래스가 있습니다: ${old.join(', ')}${old.length > 4 ? ' 등' : ''}.\n이전 컴파일 결과가 남아 있으면 톰캣이 함께 읽어 앱이 시작되지 않을 수 있습니다. 필요 없으면 삭제하고 다시 실행하세요.` : '';
        return started;
      },
    },
    findLocations: {
      value: (text) => {
        const jsp = findJsp(text);
        // 톰캣이 JSP로 만든 자바(`org.apache.jsp.index_jsp`)는 프로젝트에 없다.
        const rest = spec.findLocations(text).filter((f) => !String(f.cls || '').startsWith('org.apache.jsp.') && !jsp.some((j) => f.start < j.end && j.start < f.end));
        return [...jsp, ...rest].sort((a, b) => a.start - b.start);
      },
    },
    open: {
      value: async (found, tools) => {
        if (found.kind === 'jsp') return web ? tools.openAt(host.join(web, found.path.slice(1).replace(/\//g, '\\')), found.line - 1, Math.max(0, found.col - 1)) : false;
        const copy = found.kind === 'javac' ? copies.find(([from]) => lowerPath(found.path).startsWith(`${lowerPath(from)}\\`)) : null;
        if (copy) return tools.openAt(host.join(copy[1], found.path.slice(copy[0].length + 1)), found.line - 1, 0);
        return spec.open(found, tools);
      },
    },
    /** 톰캣이 없어 띄우지 못했다: 받을지 묻고 받는다. 설치했으면 참(같은 실행을 다시 한다). */
    failed: {
      value: async (err, tools) => {
        if (!/^no-tomcat/.test(err)) return spec.failed(err, tools);
        const found = await projectTomcats(host, { fresh: true });
        const row = found.releases?.find((each) => each.major === found.suggest);
        if (!row || row.problem) { tools.write(row?.problem || '도구 모음의 [톰캣] 버튼에서 톰캣을 선택하거나 설치한 뒤 다시 실행하세요.'); return false; }
        if (!confirm(`${err.replace(/^no-tomcat:\s*/, '')}\n\nrepo.maven.apache.org에서 Apache Tomcat ${row.version}(${megabytes(row.size)})을 다운로드해 SHA-512를 확인한 뒤 Cypher 폴더에 설치하고 다시 실행할까요?`)) {
          tools.write('도구 모음의 [톰캣] 버튼에서 톰캣을 선택하거나 설치한 뒤 다시 실행하세요.');
          return false;
        }
        return installForProject(host, row, (line) => tools.write(line));
      },
    },
  });
}
