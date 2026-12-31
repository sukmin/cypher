// 프로젝트 항목의 언어 프로필: Java(Maven·Eclipse·순수 자바 프로젝트, Eclipse JDT Language Server = jdtls).
//
// 모양은 lang-rust.js와 같다(rust.js의 createProject가 쓴다). jdtls를 다루는 법은 target\java-ide\SPIKE.md 2절을 따른다:
// - 준비됨의 기준은 language/status의 ServiceReady다(initialize 답 뒤에도 프로젝트를 가져오는 동안은 "시작 중").
// - 진행은 language/status(Starting의 글)·language/progressReport로 온다(퍼센트 숫자는 믿지 않는다).
// - jdtls는 디스크의 변경을 스스로 알아채지 못한다: 앱의 폴더 감시({"$cypher":"files"})를 workspace/didChangeWatchedFiles로 넘긴다.
// - 라이브러리·JDK의 정의는 jdt:// URI로 온다: java/classFileContents로 글을 받아 읽기 전용 탭(경로 `jdt:\…`)으로 연다.
// - Lombok: 준비된 뒤 클래스패스에 lombok jar가 있으면 그 jar를 -javaagent로 주어 서버를 한 번 다시 띄운다(프로젝트마다 기억, 신뢰한 프로젝트만).
// JDK(프로젝트마다 고르기, Temurin 받기, 도구 줄의 버튼)는 java-jdk.js, 실행(Maven, [출력] 창과 ▶)은 java-run.js,
// 톰캣(고르기·받기, 웹 프로젝트를 톰캣에서 실행)은 java-tomcat.js, 새 프로젝트(Maven 템플릿·Spring Initializr)는 java-new.js에 있다.

import { pathToUri, uriToPath } from './rust-lsp.js';
import { fenceOf } from './rust-langs.js';
import { mavenSpec, javaRunnables } from './java-run.js';
import { directSpec, editOnlyOf, isOutput, layoutOf, layoutWarning, specByKind } from './java-plain.js';
import { showNewJavaProject } from './java-new.js';
import { libraryTomcat, refreshTomcat, tomcatButton, tomcatInstalling, tomcatNotice, withTomcat } from './java-tomcat.js';
import { forgetTools, installForProject, installTemurin, javaTools, jdkButton, jdkInstalling, jdkLine, launchKey, projectTools, refreshJdk, showJdkMenu, wantedJava } from './java-jdk.js';

/** 프로젝트(소문자 경로) → -javaagent로 줄 lombok jar. */
export const LOMBOK_KEY = 'cypher.java.lombok';

const firstLine = (text) => String(text ?? '').split('\n')[0].slice(0, 400);
const lowerPath = (path) => String(path || '').replace(/\//g, '\\').replace(/\\+$/, '').toLowerCase();
const nameOf = (path) => String(path).replace(/\//g, '\\').replace(/\\+$/, '').split('\\').pop();

/** 분석 서버에 준 구성이 달라졌는지 견줄 글(Maven은 jdtls가 pom.xml을 스스로 다시 읽는다). 순수 자바의 소스 폴더는 파일의 package 글로 짐작한 것이라 빼 둔다. */
function layoutKey(host) {
  const info = host.data.info, layout = layoutOf(host);
  if (!layout) return info?.kind || '';
  return JSON.stringify([info.kind, (layout.libraries || []).map((lib) => lib.path), layout.unresolved, layout.encoding, info.kind === 'eclipse' ? layout.sources : null]);
}
/** 프로젝트의 구성이 바뀌었을 수 있는 변경(pom.xml, .classpath, jar, 폴더). */
const shapes = (changes, root) => changes.some(({ path }) => /(^|\\)(pom\.xml|\.classpath|[^\\]*\.jar)$/i.test(path) || lowerPath(path) === lowerPath(root) || !nameOf(path).includes('.'));
/** 프로젝트의 정보를 다시 읽고, 달라졌으면 JDK·톰캣을 다시 고른다. restart면 분석 서버의 구성도 맞춘다(필요하면 다시 띄운다). */
async function syncInfo(host, { restart = false } = {}) {
  const fresh = await host.refreshInfo();
  if (host.disposed() || !host.root()) return;
  if (restart && host.client() && host.data.launchedLayout != null && host.data.launchedLayout !== layoutKey(host)) {
    host.closeVirtual();
    host.setStatus('프로젝트의 구성이 바뀌어 분석 서버를 다시 시작합니다.');
    host.restartServer();
  } else if (fresh) await refreshJdk(host, { restart: 'project' });
}
/** 구성이 바뀌는 일은 여러 번에 나뉘어 온다(복사, 되돌리기): 1.5초 잠잠해진 뒤 한 번 읽는다. */
function syncSoon(host) {
  clearTimeout(host.data.infoTimer);
  host.data.infoTimer = setTimeout(() => { if (!host.disposed() && host.root()) syncInfo(host, { restart: true }); }, 1500);
}

function lombokMap() {
  try {
    const value = JSON.parse(localStorage.getItem(LOMBOK_KEY) || '{}');
    return value && typeof value === 'object' && !Array.isArray(value) ? value : {};
  } catch {
    return {};
  }
}
const lombokOf = (root) => {
  const jar = lombokMap()[lowerPath(root)];
  return typeof jar === 'string' ? jar : '';
};
function rememberLombok(root, jar) {
  const map = lombokMap();
  if (jar) map[lowerPath(root)] = jar; else delete map[lowerPath(root)];
  // 오래된 것부터 버려 200개까지만 둔다.
  const keys = Object.keys(map);
  for (const key of keys.slice(0, Math.max(0, keys.length - 200))) delete map[key];
  try { localStorage.setItem(LOMBOK_KEY, JSON.stringify(map)); } catch { /* 무시 */ }
}

// ───────────────────────── 도구(여러 항목이 함께 쓴다) ─────────────────────────

let installing = null;
/** jdtls를 받아 설치한다(사용자가 [설치]를 눌렀을 때만). 출력은 한 줄씩 onLine으로. 설치 중이면 그 약속을 같이 기다린다. 설치했으면 참. */
function installJdtls(api, onLine = () => {}) {
  if (installing) return installing;
  const channel = new api.Channel();
  channel.onmessage = (line) => onLine(String(line));
  installing = api.invoke('java_install', { what: 'jdtls', onOutput: channel })
    .then(() => true)
    .finally(() => { installing = null; forgetTools(); });
  return installing;
}

let mavenInstalling = null;
/** Maven을 받아 설치한다(사용자가 [설치]나 실행의 확인 창에서 받겠다고 했을 때만). 설치했으면 참. */
export function installMaven(api, onLine = () => {}) {
  if (mavenInstalling) return mavenInstalling;
  const channel = new api.Channel();
  channel.onmessage = (line) => onLine(String(line));
  mavenInstalling = api.invoke('java_install', { what: 'maven', onOutput: channel })
    .then(() => true)
    .finally(() => { mavenInstalling = null; forgetTools(); });
  return mavenInstalling;
}

/** 지금 다운로드해 설치하는 중인 자바 도구들의 이름. */
export const javaInstalling = () => [jdkInstalling(), tomcatInstalling(), installing && 'Java 분석 서버', mavenInstalling && 'Maven'].filter(Boolean);

// ───────────────────────── jdtls 설정 ─────────────────────────

/** extendedClientCapabilities(SPIKE 2.3): 각종 …PromptSupport를 끄면 코드 액션이 command 없이 edit으로 풀린다. */
const EXTENDED = {
  progressReportProvider: true,
  classFileContentsSupport: true,
  overrideMethodsPromptSupport: false,
  hashCodeEqualsPromptSupport: false,
  advancedOrganizeImportsSupport: false,
  generateToStringPromptSupport: false,
  advancedGenerateAccessorsSupport: false,
  generateConstructorsPromptSupport: false,
  generateDelegateMethodsPromptSupport: false,
  advancedExtractRefactoringSupport: false,
  inferSelectionSupport: [],
  moveRefactoringSupport: false,
  clientHoverProvider: false,
  clientDocumentSymbolProvider: false,
  gradleChecksumWrapperPromptSupport: false,
  resolveAdditionalTextEditsSupport: true,
  advancedIntroduceParameterRefactoringSupport: false,
  actionableRuntimeNotificationSupport: false,
  shouldLanguageServerExitOnShutdown: true,
  onCompletionItemSelectedCommand: 'editor.action.triggerParameterHints',
  actionableNotificationSupported: false,
  executeClientCommandSupport: false,
};

/** jdtls 설정(initializationOptions.settings이자 workspace/configuration의 답). */
function javaSettings(runtimes) {
  return {
    java: {
      jdt: { ls: { lombokSupport: { enabled: true }, protobufSupport: { enabled: false }, androidSupport: { enabled: false } } },
      configuration: {
        updateBuildConfiguration: 'automatic',
        // 판마다의 JDK(앱이 정한다: cypher-core의 runtimes). 프로젝트 JDK가 default다.
        runtimes,
      },
      import: {
        maven: { enabled: true, offline: { enabled: false } },
        gradle: { enabled: false },
        exclusions: ['**/node_modules/**', '**/.metadata/**', '**/archetype-resources/**', '**/META-INF/maven/**'],
      },
      // 소스 jar를 뒤에서 받는다(정의·호버가 진짜 소스로). search.maven.org를 기다리는 시간은 JVM 인자(3초)로 줄였다.
      maven: { downloadSources: true, updateSnapshots: false },
      eclipse: { downloadSources: false },
      referencesCodeLens: { enabled: false },
      implementationsCodeLens: { enabled: false },
      signatureHelp: { enabled: true, description: { enabled: true } },
      contentProvider: { preferred: null },
      completion: { enabled: true, guessMethodArguments: 'insertBestGuessedArguments', maxResults: 50, postfix: { enabled: true } },
      format: { enabled: true, onType: { enabled: true } },
      inlayHints: { parameterNames: { enabled: 'all' } },
      saveActions: { organizeImports: false },
      // 분석만 한다: target에 class를 쓰지 않는다(class는 Maven만 쓴다). 대신 열지 않은 파일의 오류는 [문제]에 나오지 않는다.
      autobuild: { enabled: false },
      symbols: { includeSourceMethodDeclarations: true },
      references: { includeDecompiledSources: true },
      server: { launchMode: 'Standard' },
      errors: { incompleteClasspath: { severity: 'warning' } },
      codeGeneration: { generateComments: false, useBlocks: true },
      foldingRange: { enabled: true },
      selectionRange: { enabled: true },
      // 밖에서 바뀐 파일을 알리면 열린 파일의 진단도 다시 낸다(SPIKE 2.12).
      edit: { validateAllOpenBuffersOnChanges: true },
    },
  };
}

/** workspace/configuration에 따로 답할 것: 생성 코드의 들여쓰기(null로 답하면 탭이 된다). unit: 고치는 파일이 쓰는 들여쓰기 한 단계. */
function configure(item, settings, unit = '    ') {
  const section = typeof item?.section === 'string' ? item.section : '';
  const tabbed = unit[0] === '\t';
  if (section === 'java.format.insertSpaces') return !tabbed;
  if (section === 'java.format.tabSize' || section === 'java.format.tabWidth') return tabbed ? 4 : unit.length;
  if (!section) return settings;
  let node = settings;
  for (const part of section.split('.')) {
    if (!node || typeof node !== 'object' || !(part in node)) return null;
    node = node[part];
  }
  return node ?? null;
}

/** jdtls의 진행 작업 이름 → 화면 글. */
const TASKS = {
  'importing maven project(s)': 'Maven 프로젝트 가져오기',
  'importing maven projects': 'Maven 프로젝트 가져오기',
  'synchronizing projects': '프로젝트 동기화',
  'building': '빌드',
  'initialize workspace': '작업 공간 준비',
  'download sources and javadoc': '소스 다운로드',
  'associate sources and javadoc with classpath': '소스 연결',
  'refreshing workspace': '작업 공간 새로 고침',
  'updating maven dependencies': 'Maven 의존성 갱신',
  'update project configuration': '프로젝트 설정 갱신',
  'setting classpath containers': '클래스패스 설정',
  'searching': '검색',
};
// 끝의 "..."·"…"는 떼고 견준다(jdtls는 "Searching..."처럼 보낸다).
const taskTitle = (task) => TASKS[String(task || '').trim().toLowerCase().replace(/\s*(\.{3}|…)$/, '')] || String(task || '작업');

/** 이만큼 소식이 없는 작업은 끝난 것으로 본다(jdtls가 complete를 보내지 않는 일이 있다). */
const REPORT_KEEP = 60_000;
/** 진행 중인 작업. */
function activeReports(host) {
  const now = Date.now();
  const reports = host.data.reports;
  if (!reports) return [];
  for (const [id, report] of reports) if (now - report.at > REPORT_KEEP) reports.delete(id);
  return [...reports.values()];
}

/** jdt:// URI → 읽기 전용 탭의 경로(`jdt:\<jar>\<패키지>\<클래스>.java`). jdt URI가 아니면 null. */
function virtualPath(uri) {
  if (typeof uri !== 'string' || !/^jdt:\/\/contents\//i.test(uri)) return null;
  const rest = uri.slice('jdt://contents/'.length).split('?')[0];
  const parts = rest.split('/').filter(Boolean).map((part) => {
    let plain = part;
    try { plain = decodeURIComponent(part); } catch { /* 그대로 */ }
    return plain.replace(/[\\/:*?"<>|\u0000-\u001f]/g, '_').slice(0, 200);
  });
  if (parts.length < 2) return null;
  parts[parts.length - 1] = parts[parts.length - 1].replace(/\.class$/i, '.java');
  if (!/\.java$/i.test(parts[parts.length - 1])) parts[parts.length - 1] += '.java';
  return `jdt:\\${parts.join('\\')}`;
}

/** 클래스패스에서 lombok jar를 찾는다(준비된 서버에 묻는다). */
async function findLombok(lsp, root) {
  const all = await lsp.request('workspace/executeCommand', { command: 'java.project.getAll', arguments: [] }, { timeout: 20000 }).catch(() => null);
  const uris = (Array.isArray(all) ? all : []).filter((uri) => typeof uri === 'string').slice(0, 30);
  if (!uris.length) uris.push(pathToUri(root));
  for (const uri of uris) {
    // test 범위는 provided(대개 Lombok의 범위)까지 담는다.
    const found = await lsp.request('workspace/executeCommand', { command: 'java.project.getClasspaths', arguments: [uri, JSON.stringify({ scope: 'test' })] }, { timeout: 20000 }).catch(() => null);
    const entries = Array.isArray(found?.classpaths) ? found.classpaths : [];
    const jar = entries.find((path) => typeof path === 'string' && /(^|[\\/])lombok(-\d[^\\/]*)?\.jar$/i.test(path));
    if (jar) return jar;
  }
  return null;
}

/**
 * 감시·밖의 알림으로 받은 변경을 서버에 넘긴다(준비된 서버만). host를 주면 잠시 뒤 열린 파일의 진단을 다시 내게 한다:
 * jdtls는 바뀐 파일을 받아 모델은 고치지만, 열린 파일의 진단은 그 파일이 바뀔 때까지 다시 내지 않는다(이 시험에서 확인).
 */
function forward(lsp, changes, host = null) {
  if (!lsp || lsp.state !== 'ready' || !changes.length) return;
  const list = changes.slice(0, 2000).map((change) => ({ uri: pathToUri(change.path), type: change.type }));
  lsp.notify('workspace/didChangeWatchedFiles', { changes: list });
  if (host) refreshSoon(host, lsp);
}

/** 열린 파일의 진단을 다시 내게 한다(0.8초 묶음, 열린 Java 파일 20개까지). java.project.refreshDiagnostics [uri, 'thisFile', false] */
function refreshSoon(host, lsp) {
  clearTimeout(host.data.refreshTimer);
  host.data.refreshTimer = setTimeout(async () => {
    if (host.disposed() || host.client() !== lsp || lsp.state !== 'ready' || !host.lsp()) return;
    const known = lsp.serverCapabilities?.executeCommandProvider?.commands || [];
    if (!known.includes('java.project.refreshDiagnostics')) return;
    for (const uri of host.openDocs().filter((each) => /\.java$/i.test(each)).slice(0, 20)) {
      if (host.client() !== lsp || lsp.state !== 'ready') return;
      await lsp.request('workspace/executeCommand', { command: 'java.project.refreshDiagnostics', arguments: [uri, 'thisFile', false] }, { timeout: 20000 }).catch(() => {});
    }
  }, 800);
}

export const javaProfile = {
  kind: 'java',
  label: 'Java 프로젝트',
  serverName: 'jdtls',
  language: 'java',
  manifest: 'pom.xml',
  keys: {
    /** 신뢰한 프로젝트 폴더(분석을 켜면 Maven이 의존성을 받고 주석 처리기·Lombok이 실행된다). */
    trusted: 'cypher.java.trusted',
    recent: 'cypher.java.recent',
  },
  // ▶는 rust-analyzer의 확장 대신 run.runnables(documentSymbol과 주석 표시)로 찾는다.
  features: { runnables: true, macro: false },
  symbolJoint: '.',
  /** 사용처 찾기를 기다리는 시간(넘으면 $/cancelRequest로 취소한다). JDK의 흔한 이름은 60초를 넘기기도 한다(SPIKE 2.8). */
  referencesTimeout: 30000,
  texts: {
    emptyHint: '자바 프로젝트 폴더(Maven·Spring·Eclipse·순수 자바)를 엽니다. 폴더를 여기로 끌어다 놓아도 됩니다.',
    pickTitle: 'Java 프로젝트 폴더',
    noManifestAsk: (parent, usable) => (usable
      ? `위쪽 폴더에 프로젝트가 있습니다. 그 프로젝트를 열까요?\n[취소]를 누르면 이 폴더만 엽니다.\n\n${parent}`
      : `이 폴더에는 자바 파일이 없습니다.\n위쪽 폴더의 프로젝트를 열까요?\n\n${parent}`),
    noManifest: (path) => `자바 프로젝트가 아닙니다(pom.xml, .classpath, .java 파일이 없음): ${path}`,
    readError: (err) => `pom.xml을 읽지 못했습니다: ${err}`,
    whole: {
      title: '여러 모듈 프로젝트의 모듈입니다',
      hint: '이 폴더는 여러 모듈로 된 Maven 프로젝트의 한 모듈입니다. 전체를 열면 다른 모듈의 파일도 열 수 있고, 모듈 사이의 참조도 분석됩니다.',
      all: '전체 열기 (권장)',
      only: '이 모듈만 열기',
      label: '전체',
    },
    memberOnly: (project, whole) => `${project}: 여러 모듈 프로젝트(${whole})의 이 모듈만 열었습니다. 다른 모듈의 파일은 열 수 없습니다.`,
    trust: ({ upper, kind }) => {
      if (kind && kind !== 'maven') return '이 프로젝트는 아직 신뢰하지 않았습니다. 분석을 켜면 프로젝트의 라이브러리(jar)를 읽고, Lombok이 있으면 이 PC에서 실행됩니다.';
      const above = upper.length ? ` 위쪽 폴더의 Maven 설정(부모 pom, .mvn)도 함께 적용됩니다: ${upper.join(', ')}` : '';
      return `이 프로젝트는 아직 신뢰하지 않았습니다. 분석을 켜면 Maven이 의존성과 플러그인을 인터넷(repo.maven.apache.org 등)에서 다운로드하고, 프로젝트가 쓰는 애너테이션 프로세서(annotation processor)와 Lombok이 이 PC에서 실행됩니다.${above}`;
    },
    runTrust: (root, kind) => `이 프로젝트는 아직 신뢰하지 않았습니다.\n실행하면 이 프로젝트의 코드와 ${kind && kind !== 'maven' ? '애너테이션 프로세서가' : 'Maven 플러그인이'} 이 PC에서 실행됩니다.\n\n${root}\n\n실행할까요?`,
    installed: 'jdtls를 설치했습니다.',
    libraryBanner: (tab) => (tab.decompiled
      ? '디컴파일한 코드입니다(읽기 전용). 소스 jar가 없어 .class에서 만든 코드라 원래 소스와 다를 수 있습니다.'
      : '라이브러리 소스입니다(읽기 전용).'),
    symbolsPlaceholder: '이름 (클래스·메서드·필드)',
    newFileHint: '예: Hello.java (com/example/Hello.java처럼 폴더를 포함할 수 있습니다)',
    newFolderHint: '예: src/test/java',
  },
  /** Claude에 넣는 코드 블록의 언어. */
  fence: fenceOf,
  /** 라이브러리(jdt:) 탭의 짧은 이름. */
  libraryName(path) {
    const m = /^jdt:\\(.+)$/i.exec(path);
    return m ? m[1] : null;
  },
  /** 흐리게 보일 폴더: 숨은 폴더, pom.xml 옆의 target, Maven이 아닌 프로젝트의 산출물 폴더. */
  dimEntry: (entry, { siblings, ...at }) => !!entry.dir && (String(entry.name).startsWith('.') || isOutput(entry, at)
    || (String(entry.name).toLowerCase() === 'target' && siblings.some((other) => !other.dir && String(other.name).toLowerCase() === 'pom.xml'))),
  lspLanguage: (path, langOf) => (langOf(path) === 'java' ? 'java' : null),

  async projectInfo(invoke, path) {
    const info = await invoke('java_project_info', { root: path });
    return {
      manifest: info.kind !== 'none',
      /** 위쪽 프로젝트의 일부로 보이는 폴더(소스 폴더 하나 등). */
      part: info.kind === 'plain' && !!info.parent_pom,
      label: info.label || '',
      editOnly: editOnlyOf(info),
      name: info.artifact_id || info.name || '',
      parent: info.parent_pom || '',
      whole: typeof info.aggregator === 'string' ? info.aggregator : '',
      upper: Array.isArray(info.upper) ? info.upper : [],
      error: info.error || '',
      raw: info,
    };
  },
  /** 정해 둔 인코딩이 MS949인 Eclipse 프로젝트의 자바 파일에 아직 한글이 없으면, 저장할 인코딩은 프로젝트의 것이다(UTF-8로 저장하면 Eclipse에서 깨진다). */
  encodingOf(host, path, file) {
    const given = String(layoutOf(host)?.encoding || '').toUpperCase();
    // eslint-disable-next-line no-control-regex
    return ['MS949', 'EUC-KR', 'CP949', 'X-WINDOWS-949'].includes(given) && file.encoding === 'UTF-8' && /\.java$/i.test(path) && /^[\x00-\x7f]*$/.test(file.text) ? 'ANSI (CP949)' : '';
  },
  /** 처음 여는 프로젝트에서 열 파일: 소스 폴더(Maven은 src\main\java) 아래의 첫 클래스(…Application.java·App.java·Main.java를 먼저), 없으면 pom.xml. */
  async firstFile(host) {
    const root = host.root();
    const sources = layoutOf(host)?.sources || [];
    const first = sources.find((source) => !source.test) || sources[0];
    let dir = first ? first.path : host.join(root, 'src\\main\\java');
    for (let depth = 0; depth < 12; depth++) {
      const entries = await host.invoke('code_list', { dir }).catch(() => null);
      if (!Array.isArray(entries) || !entries.length) break;
      const files = entries.filter((entry) => !entry.dir && /\.java$/i.test(String(entry.name)));
      if (files.length) {
        const pick = files.find((entry) => /Application\.java$/i.test(entry.name)) || files.find((entry) => /^(App|Main)\.java$/i.test(entry.name)) || files[0];
        return host.join(dir, pick.name);
      }
      const dirs = entries.filter((entry) => entry.dir && !String(entry.name).startsWith('.'));
      if (!dirs.length) break;
      dir = host.join(dir, dirs[0].name);
    }
    const pom = host.join(root, 'pom.xml');
    const [stamp] = await host.invoke('rust_stamps', { root, paths: [pom] }).catch(() => [null]);
    return stamp != null ? pom : null;
  },

  // ── 빈 화면 ──

  renderTools(host) {
    const { make, button, api } = host;
    const section = make('div', 'rust-tools');
    const head = make('div', 'rust-sec-head', '도구');
    head.append(button('다시 확인', '도구를 다시 찾기', () => fill(true), 'rust-small'));
    const rows = make('div', 'rust-tool-rows', '확인하는 중…');
    const actions = make('div', 'rust-tool-actions');
    const log = make('pre', 'rust-install-log');
    log.hidden = true;
    section.append(head, rows, actions, log);
    const line = (name, value, ok, tip = '') => {
      const row = make('div', `rust-tool${ok ? '' : ' missing'}`);
      row.append(make('span', 'rust-tool-name', name), make('span', 'rust-tool-value', value));
      if (tip) row.title = tip;
      return row;
    };
    const MAVEN = { wrapper: '프로젝트의 mvnw', path: '설치된 Maven', cypher: 'Cypher가 설치한 Maven' };
    async function fill(fresh = false) {
      rows.textContent = '확인하는 중…';
      actions.replaceChildren();
      const found = await javaTools(api, { fresh });
      if (found.error) { rows.textContent = `도구를 확인하지 못했습니다: ${found.error}`; return; }
      const majors = [...new Set(found.jdks.filter((jdk) => jdk.compiler).map((jdk) => jdk.major))].sort((a, b) => a - b);
      rows.replaceChildren(
        line('JDK', majors.length ? majors.join(' · ') : '없음', !!majors.length, found.jdks.map((jdk) => `${jdkLine(jdk)}\n${jdk.home}`).join('\n\n')),
        line('분석 서버용 자바', found.server ? `자바 ${found.server.version} — ${found.server.home}` : `없음 (자바 ${found.server_min} 이상 필요)`, !!found.server),
        line('분석 서버(jdtls)', found.jdtls ? `${found.jdtls_version} — ${found.jdtls}` : '설치되지 않음', !!found.jdtls),
        line('Maven', found.maven ? `${MAVEN[found.maven.kind] || found.maven.kind} — ${found.maven.path}` : '없음', !!found.maven),
      );
      const jdkRow = make('div', 'rust-tool-actions');
      jdkRow.append(button('JDK 목록…', '찾은 JDK 보기, Temurin 설치, JDK 폴더 추가', (ev) => showJdkMenu(host, ev, () => fill(true))),
        make('span', 'rust-dim', '프로젝트마다 자바 버전에 맞는 JDK를 선택합니다. 없는 버전은 Eclipse Temurin으로 설치할 수 있습니다.'));
      actions.append(jdkRow);
      const temurin = found.temurin.find((row) => row.major === found.server_min);
      if (!found.server && temurin) {
        const go = button(`Temurin ${temurin.major} 설치`, 'adoptium.net의 Eclipse Temurin JDK를 GitHub에서 다운로드해 설치합니다', async () => {
          go.disabled = true;
          go.textContent = '설치하는 중…';
          log.hidden = false;
          log.textContent = '';
          const put = (text) => { log.textContent = `${log.textContent}${text}\n`.slice(-6000); log.scrollTop = log.scrollHeight; };
          await installTemurin(api, temurin.major, put).catch((err) => put(`설치하지 못했습니다: ${err}`));
          fill(true);
        });
        go.disabled = !!found.jdk_installing;
        const row = make('div', 'rust-tool-actions');
        row.append(go, make('span', 'rust-dim', `분석 서버를 실행할 자바가 없습니다. Eclipse Temurin ${temurin.version} JDK(약 ${Math.round(temurin.size / 1048576)}MB)를 GitHub(adoptium)에서 다운로드해 SHA-256을 확인한 뒤 설치합니다.`));
        actions.append(row);
      }
      if (!found.jdtls) {
        const go = button('jdtls 설치', 'download.eclipse.org에서 jdtls를 다운로드해 설치합니다', async () => {
          go.disabled = true;
          go.textContent = '설치하는 중…';
          log.hidden = false;
          log.textContent = '';
          const ok = await installJdtls(api, (text) => { log.textContent = `${log.textContent}${text}\n`.slice(-6000); log.scrollTop = log.scrollHeight; })
            .catch((err) => { log.textContent += `${err}\n`; return false; });
          log.textContent += ok ? '설치했습니다.\n' : '설치하지 못했습니다.\n';
          fill(true);
        });
        const row = make('div', 'rust-tool-actions');
        row.append(go, make('span', 'rust-dim', `download.eclipse.org에서 jdtls ${found.jdtls_version}(약 50MB)을 다운로드해 SHA-256을 확인한 뒤 설치합니다.`));
        actions.append(row);
      }
      if (!found.maven) {
        const go = button(found.maven_installing ? '설치하는 중…' : 'Maven 설치', 'repo.maven.apache.org에서 Maven을 다운로드해 설치합니다', async () => {
          go.disabled = true;
          go.textContent = '설치하는 중…';
          log.hidden = false;
          log.textContent = '';
          const ok = await installMaven(api, (text) => { log.textContent = `${log.textContent}${text}\n`.slice(-6000); log.scrollTop = log.scrollHeight; })
            .catch((err) => { log.textContent += `${err}\n`; return false; });
          log.textContent += ok ? '설치했습니다.\n' : '설치하지 못했습니다.\n';
          fill(true);
        });
        go.disabled = !!found.maven_installing;
        const row = make('div', 'rust-tool-actions');
        row.append(go, make('span', 'rust-dim', `실행에 쓸 Maven이 없습니다(프로젝트의 mvnw, PATH의 mvn 모두 없음). repo.maven.apache.org에서 Maven ${found.maven_version || ''}(약 9MB)을 다운로드해 SHA-512를 확인한 뒤 설치합니다.`));
        actions.append(row);
      }
    }
    fill();
    return section;
  },

  install: (host, onLine) => installJdtls(host.api, onLine),

  /** 빈 화면의 [새 프로젝트…]: Maven 템플릿 또는 Spring Boot(start.spring.io). */
  newProject: {
    label: '새 프로젝트…',
    tip: 'Maven 템플릿, Spring Boot(start.spring.io), 순수 자바로 새 프로젝트 만들기',
    show: (host, box) => showNewJavaProject(host, box, { tools: () => javaTools(host.api) }),
  },

  /** 도구 줄의 프로젝트 JDK·톰캣 버튼과, 프로젝트를 연 뒤 JDK와 톰캣 알아보기(알림 띠도 그린다). */
  barTool: (host) => {
    const tools = document.createDocumentFragment();
    tools.append(jdkButton(host), tomcatButton(host));
    return tools;
  },
  opened: (host) => {
    // 앞서 열려 있던 프로젝트의 것은 버린다.
    clearTimeout(host.data.infoTimer);
    Object.assign(host.data, { tools: null, launched: '', jdkWarn: '', lombokNote: '', lombokRefused: false, lombokTries: 0, tomcats: null, launchedTomcat: null, launchedLayout: null });
    // 톰캣은 JDK에 맞춰 고르므로 JDK를 알아본 뒤에 본다.
    host.data.onJdk = () => refreshTomcat(host);
    host.data.otherNotice = () => tomcatNotice(host);
    refreshTomcat(host);
    host.notice('', []);
    refreshJdk(host);
  },

  // ── 분석 서버 ──

  lsp: {
    /** initialize 답 뒤에도 프로젝트를 가져오는 동안은 준비되지 않았다: language/status의 ServiceReady를 기다린다. */
    readyOnStart: false,
    async options(host) {
      const found = await projectTools(host, { fresh: true });
      if (found.error) throw new Error(found.error);
      if (!found.jdtls) throw new Error('jdtls가 설치되어 있지 않습니다. [설치]를 누르면 download.eclipse.org에서 다운로드합니다(약 50MB).');
      if (!found.server) throw new Error(`자바: 분석 서버를 실행할 자바 ${found.server_min} 이상이 없습니다. [Temurin ${found.server_min} 설치]를 누르면 GitHub(adoptium)에서 다운로드합니다.`);
      host.data.tools = found;
      const launched = launchKey(found);
      if (host.data.launched && host.data.launched !== launched) host.closeVirtual();
      host.data.launched = launched;
      const tomcat = await libraryTomcat(host);
      host.data.launchedTomcat = tomcat;
      host.data.launchedLayout = layoutKey(host);
      const root = host.root();
      let lombok = host.trusted() && !host.data.lombokRefused ? lombokOf(root) : '';
      if (lombok) {
        // 기억해 둔 것이 너무 낡은 판이면(0.34.0이 기억한 것 등) 바꾼다. 확인하지 못하면(파일이 없어짐) 그대로 두어 startFailed가 다룬다.
        const pick = await host.invoke('java_lombok_pick', { jar: lombok }).catch(() => null);
        if (pick && lowerPath(pick.jar) !== lowerPath(lombok)) { lombok = ''; rememberLombok(root, ''); }
      }
      host.data.lombok = lombok;
      const settings = javaSettings(found.runtimes);
      const initialize = {};
      /** 서버에 알릴 뿌리: Maven은 프로젝트 폴더, 그 밖에는 앱이 만든 분석용 프로젝트(소스 폴더가 연결된 폴더. 사용자의 폴더에는 쓰지 않는다). */
      const setRoot = (path) => {
        const rootUri = pathToUri(path);
        Object.assign(initialize, {
          rootPath: path,
          rootUri,
          workspaceFolders: [{ uri: rootUri, name: nameOf(root) }],
          initializationOptions: { bundles: [], workspaceFolders: [rootUri], settings, extendedClientCapabilities: EXTENDED },
        });
      };
      setRoot(root);
      return {
        settings,
        launch: async (channel) => {
          const started = await host.invoke('java_lsp_start', {
            root, java: found.server.home, projectJdk: found.project?.home || null, tomcat: tomcat || null, runtimes: JSON.stringify(found.runtimes), lombok: lombok || null, onMessage: channel,
          });
          if (started.workspace) setRoot(started.workspace);
          return started;
        },
        initialize,
        configuration: (item, given) => configure(item, given, host.unitOf(item?.scopeUri)),
      };
    },
    /** 띄우지 못했다: 기억한 lombok jar가 없어졌으면 잊고 다시 띄운다(참을 돌려주면 다시 띄운다). */
    startFailed(host, err) {
      if (!/^lombok:/.test(String(err?.message || err)) || !host.data.lombok) return false;
      rememberLombok(host.root(), '');
      // 이 항목에서는 Lombok을 다시 찾지 않는다: 같은 jar를 또 찾아 다시 띄우고 또 거절당하는 일이 끝없이 되풀이된다(공유 폴더의 저장소 등).
      host.data.lombokRefused = true;
      host.setStatus(`Lombok jar를 쓸 수 없어 Lombok 없이 분석합니다: ${firstLine(err?.message || err)}`);
      return true;
    },
    setup(client, host) {
      host.data.reports = new Map();
      // 버튼·알림을 다시 그리고, 띄울 준비를 하는 사이에 JDK를 바꿨으면 그것으로 다시 띄운다.
      refreshJdk(host, { restart: 'project' });
      // jdtls에 더 밝힐 것: 바뀐 파일 알림(앱의 폴더 감시를 넘긴다), 서버 명령 실행, 작업 공간 폴더.
      client.use({
        capabilities: {
          workspace: {
            didChangeWatchedFiles: { dynamicRegistration: false, relativePatternSupport: true },
            executeCommand: { dynamicRegistration: false },
            workspaceFolders: true,
          },
        },
      });
      client.on('language/status', (params) => {
        if (!params || typeof params !== 'object') return;
        host.data.status = { type: String(params.type || ''), message: String(params.message || '') };
        if (params.type === 'ServiceReady') host.ready(client);
        // ServiceReady가 오지 않는 경우에 대비해 Started(Ready) 뒤 잠시 기다려 준비된 것으로 본다.
        else if (params.type === 'Started') setTimeout(() => host.ready(client), 15000);
        else if (params.type === 'Error') host.setStatus(`jdtls: ${firstLine(params.message)}`);
        host.progressSoon();
      });
      client.on('language/progressReport', (params) => {
        const id = String(params?.id ?? '');
        if (!id) return;
        if (params.complete) host.data.reports.delete(id);
        else host.data.reports.set(id, { task: String(params.task || ''), status: String(params.status || ''), at: Date.now() });
        host.progressSoon();
        // 끝났다는 소식이 끝내 오지 않으면 그때 표시를 걷는다.
        clearTimeout(host.data.reportTimer);
        if (host.data.reports.size) host.data.reportTimer = setTimeout(() => { if (!host.disposed()) host.progressSoon(); }, REPORT_KEEP + 500);
      });
      client.on('language/eventNotification', (params) => {
        // 100: 클래스패스가 바뀜, 200: 프로젝트를 가져옴 → 그동안 빈 답을 받은 인레이 힌트를 다시 묻는다.
        if (params?.eventType === 100 || params?.eventType === 200) host.hints().settled();
      });
      // 앱의 폴더 감시가 본 변경(.java·pom.xml·폴더)
      client.on('$cypher/files', (message) => {
        const changes = (Array.isArray(message?.changes) ? message.changes : [])
          .filter((change) => change && typeof change.path === 'string' && [1, 2, 3].includes(change.type));
        forward(client, changes.filter((change) => !/(^|\\)\.classpath$|\.jar$/i.test(change.path)), host);
        if (shapes(changes, host.root())) syncSoon(host);
        // 감시가 끊겼다(폴더가 지워졌거나 접근이 끊김): 이제부터는 Cypher가 아는 변경만 넘긴다.
        if (message?.ended && client.process) { client.process.watching = false; host.paintChip(); }
      });
    },
    reset(host) {
      clearTimeout(host.data.refreshTimer);
      clearTimeout(host.data.reportTimer);
      host.data.reports?.clear();
      host.data.status = null;
    },
    busy: (host) => activeReports(host).length > 0,
    busyText: (host) => {
      const report = activeReports(host)[0];
      return report ? `${taskTitle(report.task)} 중` : '분석 중';
    },
    /** 도구 줄의 표시(띄우는 중): 가져오기의 진행. */
    chipStarting(host) {
      const report = activeReports(host)[0];
      if (report) return { text: `${taskTitle(report.task)} 중…`, tip: [report.task, report.status].filter(Boolean).join(' — ') };
      return { text: '분석 서버 시작 중…', tip: host.data.status?.message || '' };
    },
    chipReady(host, lsp) {
      const base = lsp?.process ? `${lsp.process.version}\n${lsp.process.path}${host.data.tools?.project ? `\n프로젝트 JDK: 자바 ${host.data.tools.project.version} — ${host.data.tools.project.home}` : ''}${host.data.tools?.server ? `\n분석 서버용 자바: ${host.data.tools.server.version} — ${host.data.tools.server.home}` : ''}${host.data.launchedTomcat ? `\n서블릿 API: ${host.data.launchedTomcat}` : ''}${host.data.lombok ? `\nLombok: ${host.data.lombok}` : ''}${lsp.process.watching === false ? '\n폴더 변경을 감시하지 못해, 다른 곳에서 바뀐 파일은 분석에 반영되지 않을 수 있습니다.' : ''}` : '';
      const report = activeReports(host)[0];
      if (report) return { text: `${taskTitle(report.task)} 중…`, tip: [report.task, report.status].filter(Boolean).join(' — '), tone: 'busy' };
      if (host.data.jdkWarn) return { text: '분석 준비됨(JDK 확인)', tip: `${host.data.jdkWarn}\n\n${base}`, tone: 'warn' };
      const missing = layoutWarning(host);
      if (missing) return { text: missing.text, tip: `${missing.tip}\n\n${base}`, tone: 'warn' };
      if (host.data.lombokNote) return { text: '분석 준비됨(Lombok 없이)', tip: `${host.data.lombokNote}\n\n${base}`, tone: 'warn' };
      return { text: '분석 준비됨', tip: base, tone: 'ok' };
    },
    errorAction(note, host) {
      if (/jdtls가 설치되어 있지 않습니다/.test(note)) return ['설치', () => host.installFromChip()];
      if (/^자바:/.test(note)) {
        const major = host.data.tools?.server_min || 25;
        return [`Temurin ${major} 설치`, async () => {
          // 분석 서버만 돌릴 자바다: 이 프로젝트의 JDK로 고르지 않는다(자동 고르기에는 든다).
          const ok = await installTemurin(host.api, major, (line) => host.setStatus(`Temurin ${major}: ${firstLine(line)}`)).then(() => true, (err) => { host.setStatus(`Temurin ${major}: ${err}`); return false; });
          // 설치가 끝난 것을 보고 이미 다시 띄우는 중이면(refreshJdk, 거듭 누름) 두 번 띄우지 않는다.
          if (ok && !host.disposed() && host.startError()) host.restartServer();
        }];
      }
      return null;
    },
    /** 준비된 뒤: 꺼져 있던 동안 바뀐 파일 반영, JDK 판 확인, Lombok 찾기. */
    async afterReady(host) {
      const lsp = host.client();
      if (!lsp) return;
      // 서버가 꺼진 동안 바뀐 파일은 다시 띄워도 반영되지 않는다(SPIKE 2.12): 프로젝트 폴더가 바뀌었다고 알린다.
      forward(lsp, [{ path: host.root(), type: 2 }, ...(layoutOf(host)?.sources || []).map((source) => ({ path: source.path, type: 2 }))]);
      const need = wantedJava(host);
      const have = host.data.tools?.project?.major;
      host.data.jdkWarn = need && have && need > have
        ? `이 프로젝트는 자바 ${need}을(를) 씁니다. 지금 JDK는 자바 ${have}라 분석이 맞지 않을 수 있습니다. 도구 모음의 [JDK ${have}] 버튼에서 자바 ${need} 이상의 JDK를 선택하거나 설치하세요.`
        : '';
      if (host.data.jdkWarn) { host.setStatus(host.data.jdkWarn); host.paintChip(); }
      if (!host.trusted() || host.data.lombokRefused) return;
      const found = await findLombok(lsp, host.root()).catch(() => null);
      if (!found || host.client() !== lsp || host.disposed()) return;
      // 낡은 Lombok(1.18.20 미만)은 분석 서버에 붙여도 풀리지 않는다: 저장소(~\.m2)에 있는 가장 새 것을 대신 쓴다(실행에는 프로젝트의 것 그대로).
      const pick = await host.invoke('java_lombok_pick', { jar: found }).catch(() => ({ jar: found }));
      if (host.client() !== lsp || host.disposed()) return;
      // 이미 붙어 있으면 프로젝트의 것이 바뀌었을 때(pom에서 판을 올림)만 갈아 끼운다.
      if (host.data.lombok && (!pick.jar || lowerPath(pick.jar) === lowerPath(host.data.lombok) || host.data.lombokTries >= 3)) return;
      if (!pick.jar) {
        host.data.lombokRefused = true;
        host.data.lombokNote = `Lombok ${pick.version}은(는) 버전이 너무 낮아 분석 서버에서 사용할 수 없습니다. Lombok 없이 분석하므로 @Data·@Builder 등이 만드는 메서드가 오류로 보일 수 있습니다(실행에는 영향 없음). Lombok을 1.18.20 이상으로 업데이트하세요.`;
        host.setStatus(host.data.lombokNote);
        host.paintChip();
        return;
      }
      const jar = pick.jar;
      // 다시 띄워도 붙지 않는 것이 되풀이되면(고른 jar가 띄울 때마다 달라지는 저장소 등) 그만둔다.
      host.data.lombokTries = (host.data.lombokTries || 0) + 1;
      if (host.data.lombokTries > 3) { host.data.lombokRefused = true; return; }
      rememberLombok(host.root(), jar);
      host.setStatus(pick.replaced ? `Lombok ${pick.version}은(는) 버전이 너무 낮아 분석에는 다른 버전을 사용합니다. 분석 서버를 다시 시작합니다: ${jar}` : `Lombok을 찾아 분석 서버를 다시 시작합니다: ${jar}`);
      host.restartServer();
    },
    /** 밖(Claude 세션 등)에서 바뀐 파일들: 폴더 감시가 없을 때만 넘긴다(있으면 감시가 이미 넘겼다). */
    async externalChange(host, paths) {
      const lsp = host.client();
      if (!lsp || lsp.process?.watching !== false) return;
      if (shapes(paths.map((path) => ({ path })), host.root())) syncSoon(host);
      const wanted = paths.filter((path) => /\.java$|(^|\\)pom\.xml$/i.test(path));
      if (!wanted.length) return;
      const stamps = await host.invoke('rust_stamps', { root: host.root(), paths: wanted }).catch(() => wanted.map(() => 0));
      forward(lsp, wanted.map((path, index) => ({ path, type: stamps[index] == null ? 3 : 2 })), host);
    },
    /** 이 항목이 직접 한 파일 일(만들기·이름 바꾸기·지우기·저장): 폴더 감시가 없을 때만 넘긴다. */
    touched(host, changes) {
      const lsp = host.client();
      if (!lsp || lsp.process?.watching !== false) return;
      if (shapes(changes, host.root())) syncSoon(host);
      forward(lsp, changes, host);
    },
    /** jdt:// URI → 읽기 전용 탭의 경로. */
    virtualPath,
    /** 라이브러리 문서의 글(java/classFileContents). */
    async libraryDoc(lsp, uri) {
      const text = await lsp.request('java/classFileContents', { uri }, { timeout: 30000 });
      if (typeof text !== 'string') throw new Error('라이브러리 소스를 불러오지 못했습니다.');
      return text.replace(/\r\n?/g, '\n');
    },
    /** FernFlower가 디컴파일한 글인지(소스 jar가 없을 때). */
    decompiled: (text) => /decompiled from a \.class file/i.test(String(text).slice(0, 300)),
    /** 서버가 시킨 명령: 아는 것만 한다. 했으면 참. */
    serverCommand(host, view, command, { applyWorkspaceEdit }) {
      const lsp = host.lsp();
      const name = String(command?.command || '');
      const args = Array.isArray(command?.arguments) ? command.arguments : [];
      if (name === 'java.apply.workspaceEdit') {
        if (args[0] && typeof args[0] === 'object') applyWorkspaceEdit(args[0], { title: command.title || '분석 서버의 편집' });
        return true;
      }
      const known = lsp?.serverCapabilities?.executeCommandProvider?.commands || [];
      // 완성을 고른 기록(서버가 다음 완성의 순서에 쓴다). jdtls는 메서드 완성에 시그니처 도움말 명령을 따로 붙이지 않으므로
      // 고른 뒤 커서가 호출의 괄호 안이면 시그니처 도움말을 연다. 서버가 밝히지 않은 명령이면 기록은 조용히 넘긴다.
      if (name === 'java.completion.onDidSelect') {
        const sel = view?.state?.selection?.main;
        if (sel && !view.composing) {
          const line = view.state.doc.lineAt(sel.from);
          if (/\([^()]*$/.test(line.text.slice(0, sel.from - line.from))) host.signatureHelp(view);
        }
        if (!known.includes(name)) return true;
      }
      if (!lsp || !known.includes(name)) return false;
      // 서버 쪽 명령(완성을 고른 기록 java.completion.onDidSelect 등)은 서버에 실행하라고 돌려보낸다.
      lsp.request('workspace/executeCommand', { command: name, arguments: args }, { timeout: 30000 })
        .catch((err) => { if (name !== 'java.completion.onDidSelect') host.setStatus(`명령을 실행하지 못했습니다(${name}): ${firstLine(err?.message || err)}`); });
      return true;
    },
  },

  /** 실행([출력] 창, ▶): Maven은 java-run.js, 순수 자바·Eclipse는 java-plain.js, 톰캣은 java-tomcat.js. */
  run: {
    /** 실행 전에(저장한 뒤): pom.xml·lib를 고치고 바로 실행해도 맞는 JDK로 돌게 프로젝트의 정보를 다시 읽는다. */
    before: (host) => syncInfo(host),
    /** [출력] 창(rust-run.js)에 넘길 꼴. ctx: { current() — 지금 탭 { path, text } }. */
    spec: (host, ctx) => {
      const deps = {
        jdk: async () => (await projectTools(host)).project?.home || '',
        installJdk: (major, onLine) => installForProject(host, major, onLine),
        suggestJdk: async () => {
          const tools = await projectTools(host);
          const want = wantedJava(host) || tools.server_min || 25;
          return (tools.temurin?.find((row) => row.major >= want) || tools.temurin?.at(-1))?.major || 25;
        },
        installMaven: (onLine) => installMaven(host.api, onLine),
        tomcat: () => libraryTomcat(host),
        current: () => ctx.current(),
      };
      return withTomcat(host, deps, specByKind(host, mavenSpec(host, deps), directSpec(host, deps)));
    },
    /** ▶를 달 것(main·@Test). */
    runnables: (host, lsp, tab, view, opts) => javaRunnables(host, lsp, tab, view, opts),
  },
};

export { uriToPath };
