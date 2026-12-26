// Java 프로젝트의 실행: Maven 실행 구성, [출력]의 위치 링크, 줄 번호 옆 ▶(main·@Test). Maven이 아닌 것(순수 자바·Eclipse)은 java-plain.js.
//
// rust-run.js의 [출력] 창(createRunner)에 넘길 꼴(spec)을 만든다. 실행은 앱의 java_run_start(java_ide.rs): 프로그램은 앱이 찾은
// Maven뿐이고(화면은 인자만 준다), 인자에 명령 해석기가 다르게 읽는 글자(% ^ ! " & | < > ( ))는 앱이 받지 않는다.
// - 실행 구성(DESIGN.md 5절): 실행(Spring Boot면 spring-boot:run, 아니면 지금 파일의 main을 compile exec:java) · 테스트 · 컴파일 · 패키지 · clean · 직접 입력.
// - ▶: jdtls는 실행 렌즈를 주지 않는다(SPIKE 2.11). documentSymbol과 본문의 주석 표시(@Test 등)로 main(String[])·테스트 메서드·테스트 클래스를 찾는다.
// - 출력의 위치: 컴파일 오류 `[ERROR] /C:/…/X.java:[12,5]`(열은 탭을 8칸으로 센 것), 스택 줄 `at pkg.Class.method(File.java:17)`·
//   `at pkg.Class.main (App.java:15)`, surefire 요약 `[ERROR]   CalculatorTest.wrongExpectation:21 …`. 프로젝트의 파일은 편집기로,
//   찾지 못한 스택 줄(라이브러리)은 분석 서버가 준비됐을 때 java.project.resolveStackTraceLocation으로 찾아 읽기 전용 탭으로 연다.
// 서버의 답·Maven의 출력은 믿지 않는 글이다: 위치는 앱의 경로 검사(rust_stamps·rust_file_read)를 거쳐서만 연다.

import { toOffset } from './rust-lsp.js';
import { argsLine } from './rust-run.js';
import { directPlans, isDirect } from './java-plain.js';

const IDENT = '[\\p{L}_$][\\p{L}\\p{N}_$]*';
// 경로의 길이는 500자까지만 본다(아주 긴 줄에서 정규식이 오래 돌지 않게).
const COMPILE = /\[(?:ERROR|WARNING)\]\s+(\/?[A-Za-z]:[\\/][^[\]\r\n]{1,500}?\.java):\[(\d+),(\d+)\]/d;
// 스택 줄: 모듈·클래스 로더 앞붙이(`java.base/`, `app//`)는 건너뛴다. 메서드 이름에는 `<init>`·`lambda$main$0`이 온다.
const STACK = new RegExp(`\\bat\\s+(?:[\\w.$@-]*\\/{1,2})?((?:${IDENT}\\.)+[\\p{L}\\p{N}_$<>]+)\\s?\\(([^()\\\\/:\\s]{1,200}\\.java):(\\d+)\\)`, 'dgu');
const SUMMARY = new RegExp(`^\\s*\\[(?:ERROR|WARNING)\\]\\s+((?:${IDENT}\\.)*${IDENT})\\.(${IDENT}):(\\d+)(?=\\s|$)`, 'du');

/** [출력]의 한 줄에서 위치를 찾는다: [{ start, end, kind, path?, cls?, file?, line, col, raw }] (start·end는 글자 자리). */
export function findMavenLocations(text) {
  const found = [];
  const overlaps = (start, end) => found.some((f) => start < f.end && f.start < end);
  const compile = COMPILE.exec(text);
  if (compile?.indices) {
    const path = compile[1].replace(/^\/(?=[A-Za-z]:)/, '').replace(/\//g, '\\');
    found.push({ start: compile.indices[1][0], end: compile.indices[0][1], kind: 'compile', path, line: Number(compile[2]), col: Number(compile[3]) });
  }
  STACK.lastIndex = 0;
  for (let m = STACK.exec(text); m; m = STACK.exec(text)) {
    const start = m.indices[1][0], end = m.indices[0][1];
    if (!overlaps(start, end)) found.push({ start, end, kind: 'stack', cls: m[1], file: m[2], line: Number(m[3]), col: 1, raw: text.slice(Math.max(0, m.index), end).trim() });
  }
  const summary = SUMMARY.exec(text);
  if (summary?.indices) {
    const start = summary.indices[1][0], end = summary.indices[3][1];
    if (!overlaps(start, end)) found.push({ start, end, kind: 'summary', cls: summary[1], method: summary[2], line: Number(summary[3]), col: 1 });
  }
  return found.filter((f) => f.line > 0).sort((a, b) => a.start - b.start);
}

// ───────────────────────── main·테스트 찾기 ─────────────────────────

export const TEST_MARK = /@(?:[\w.]+\.)?(?:Test|ParameterizedTest|RepeatedTest|TestFactory|TestTemplate)\b/;
const SPRING_MARK = /@(?:[\w.]+\.)?SpringBootApplication\b/;
const MAIN_NAME = /^main\s*\(\s*(?:java\.lang\.)?String\s*(?:\[\s*\]|\.\.\.)\s*\)/;
const MAIN_BARE = /^main\s*\(\s*\)/; // 자바 25부터: 인자 없는 main
const PACKAGE = /^\s*package\s+([\p{L}_$][\p{L}\p{N}_$]*(?:\s*\.\s*[\p{L}_$][\p{L}\p{N}_$]*)*)\s*;/mu;
// 본문에서 main 찾기(분석 서버 없이, 실행 구성의 "실행"에 쓴다): static … void main(String[] args) / (String... args) / (String args[]).
const MAIN_PARAM = `(?:final\\s+|@[\\w.]{1,100}\\s+)*(?:java\\.lang\\.)?String\\s*(?:@[\\w.]{1,100}\\s*)?(?:\\[\\s*\\]|\\.\\.\\.|${IDENT}\\s*\\[\\s*\\])`;
const MAIN_TEXT = new RegExp(`\\bstatic\\b[^;{}()]*\\bvoid\\s+main\\s*\\(\\s*${MAIN_PARAM}`, 'u');
// 자바 25부터는 static이 아니어도, 인자가 없어도 된다(JEP 512).
const MAIN_TEXT_25 = new RegExp(`\\bvoid\\s+main\\s*\\(\\s*(?:\\)|${MAIN_PARAM})`, 'u');
/** static이 아니거나 인자가 없는 main도 실행할 수 있는지: 자바 25부터, JDK로 바로 돌리는 프로젝트만. */
const looseMain = (ph) => isDirect(ph) && (ph.data.info?.java_version || ph.data.tools?.project?.major || 0) >= 25;

/** 글에서 주석과 문자열을 지운다(같은 길이로: 자리가 그대로). main·주석 표시를 찾을 때 주석 안의 글에 속지 않게. */
function stripComments(text) {
  return text.replace(/\/\*[\s\S]*?\*\/|\/\/[^\n]*|"(?:\\.|[^"\\\n])*"/g, (m) => m.replace(/[^\n]/g, ' '));
}

/** 파일 글에서 main 클래스: { fqn, name, spring } 또는 null. 이름은 파일 이름(공개 최상위 클래스). loose: 자바 25의 main도 본다. */
export function mainOfText(path, text, loose = false) {
  const name = String(path).replace(/\//g, '\\').split('\\').pop().replace(/\.java$/i, '');
  if (!new RegExp(`^${IDENT}$`, 'u').test(name)) return null;
  const plain = stripComments(String(text || ''));
  if (!MAIN_TEXT.test(plain) && !(loose && MAIN_TEXT_25.test(plain))) return null;
  const pkg = PACKAGE.exec(plain)?.[1]?.replace(/\s+/g, '') || '';
  return { fqn: pkg ? `${pkg}.${name}` : name, name, spring: SPRING_MARK.test(plain) };
}

/** 프로젝트에 맞춰 지금 글의 main을 찾는다. */
export const mainOf = (ph, cur) => (cur && /\.java$/i.test(cur.path) ? mainOfText(cur.path, cur.text, looseMain(ph)) : null);

/** 파일이 든 Maven 모듈의 폴더(가장 가까운 pom.xml의 폴더, 프로젝트 폴더까지). 같은 폴더는 기억해 둔다. */
async function moduleOf(ph, path) {
  const root = ph.root();
  const cache = (ph.data.moduleDirs ??= new Map());
  const dirs = [];
  let dir = ph.norm(path).replace(/\\[^\\]+$/, '');
  while (dir && dir.toLowerCase().startsWith(root.toLowerCase()) && dirs.length < 40) {
    dirs.push(dir);
    if (dir.toLowerCase() === root.toLowerCase()) break;
    dir = dir.replace(/\\[^\\]+$/, '');
  }
  const key = dirs[0]?.toLowerCase() || '';
  if (cache.has(key)) return cache.get(key);
  const stamps = await ph.invoke('rust_stamps', { root, paths: dirs.map((d) => ph.join(d, 'pom.xml')) }).catch(() => []);
  const at = dirs.findIndex((_, index) => stamps[index] != null);
  const found = at < 0 ? root : dirs[at];
  if (cache.size > 200) cache.clear();
  cache.set(key, found);
  return found;
}

/** 프로젝트 폴더에서 본 모듈의 상대 경로(`-pl`에 준다, `/` 구분). 같으면 빈 글. */
const moduleRel = (ph, dir) => (dir.toLowerCase() === ph.root().toLowerCase() ? '' : dir.slice(ph.root().length + 1).replace(/\\/g, '/'));

/** main 실행의 꼴. 여러 모듈 프로젝트의 모듈이면 그 모듈 폴더에서 돌린다(다른 모듈은 미리 install돼 있어야 한다: Maven 3의 한계). */
function mainPlan(ph, dir, main) {
  const args = main.spring ? ['spring-boot:run'] : ['compile', 'exec:java', `-Dexec.mainClass=${main.fqn}`];
  const rel = moduleRel(ph, dir);
  const cwd = rel ? dir : '';
  // 모듈 폴더에서 돌리면 Maven은 다른 모듈을 로컬 저장소(~/.m2)에서 찾는다: 실패하면 무엇을 할지 상태 줄에 알린다.
  const note = rel ? `모듈 폴더(${rel})에서 실행합니다. 다른 모듈을 쓰는 모듈이면 먼저 프로젝트 폴더에서 install해 두어야 합니다(직접 입력: install -DskipTests).` : '';
  return { title: `실행: ${main.name}${main.spring ? ' (Spring Boot)' : ''}`, args, cwd, env: null, note };
}

/** 테스트 실행의 꼴: 모듈이면 프로젝트 폴더에서 `-pl 모듈 -am`으로(다른 모듈의 시험은 거른다). */
function testPlan(ph, dir, filter, title) {
  const rel = moduleRel(ph, dir);
  const args = rel ? ['test', '-pl', rel, '-am', `-Dtest=${filter}`, '-Dsurefire.failIfNoSpecifiedTests=false'] : ['test', `-Dtest=${filter}`];
  return { title, args, cwd: '', env: null };
}

/**
 * ▶를 달 것(rust-hints.js의 ide.runnables): documentSymbol로 형(클래스)과 메서드를 받아, 선언 앞의 글(주석 표시·한정자)을 본다.
 * jdtls의 DocumentSymbol.range는 Javadoc·주석 표시까지 담는다(selectionRange는 이름).
 */
export async function javaRunnables(ph, lsp, tab, view, { signal } = {}) {
  if (!/\.java$/i.test(tab.path) || tab.virtual || !view) return [];
  const symbols = await lsp.requestFor(tab.uri, 'textDocument/documentSymbol', { textDocument: { uri: tab.uri } }, { signal, timeout: 15000 });
  if (!Array.isArray(symbols) || !symbols.length || !symbols[0]?.selectionRange) return [];
  const doc = view.state.doc;
  const plain = stripComments(doc.toString());
  const head = (symbol) => plain.slice(toOffset(doc, symbol.range.start), toOffset(doc, symbol.selectionRange.start));
  const pkg = symbols.find((s) => s.kind === 4)?.name || PACKAGE.exec(plain)?.[1]?.replace(/\s+/g, '') || '';
  // Maven이 아니면 JDK로 바로 돌린다: 돌릴 수 있는 테스트(JUnit jar)는 앱이 알아본 것(layout.tests)을 따른다.
  const direct = isDirect(ph) ? directPlans(ph) : null;
  const loose = looseMain(ph);
  const isTest = direct ? !!direct.tests : /\\src\\test\\/i.test(ph.norm(tab.path));
  const dir = direct ? '' : await moduleOf(ph, tab.path);
  const out = [];
  const at = (symbol) => ({ targetUri: tab.uri, targetSelectionRange: symbol.selectionRange });
  const make = (label, plan, symbol) => ({ label, title: plan.title, command: `${direct ? 'java' : 'mvn'} ${argsLine(plan.args)}`, location: at(symbol), java: plan });
  for (const type of symbols.filter((s) => [5, 10, 11, 23].includes(s.kind) && s.range && s.selectionRange)) {
    const name = String(type.name).replace(/<.*$/, '').trim();
    if (!new RegExp(`^${IDENT}$`, 'u').test(name)) continue;
    const fqn = pkg ? `${pkg}.${name}` : name;
    const spring = SPRING_MARK.test(head(type));
    const tests = [];
    for (const method of (Array.isArray(type.children) ? type.children : []).filter((c) => c?.kind === 6 && c.range && c.selectionRange)) {
      const decl = head(method);
      const mname = String(method.name).replace(/\s*\(.*$/s, '');
      if (MAIN_NAME.test(String(method.name)) ? loose || /\bstatic\b/.test(decl) : loose && MAIN_BARE.test(String(method.name))) {
        out.push(make(`main ${fqn}`, direct ? direct.main({ fqn, name }) : mainPlan(ph, dir, { fqn, name, spring }), method));
      } else if (isTest && TEST_MARK.test(decl) && new RegExp(`^${IDENT}$`, 'u').test(mname)) {
        tests.push(mname);
        if (!direct) out.push(make(`test ${fqn}#${mname}`, testPlan(ph, dir, `${name}#${mname}`, `테스트: ${name}.${mname}`), method));
        // JUnit 4의 실행기는 메서드 하나만 돌리지 못한다: 클래스의 ▶만 단다.
        else if (direct.tests === 'junit5') out.push(make(`test ${fqn}#${mname}`, direct.test({ fqn, name }, mname), method));
      }
    }
    if (tests.length) out.push(make(`test-class ${fqn}`, direct ? direct.test({ fqn, name }) : testPlan(ph, dir, name, `테스트: ${name} 전체`), type));
  }
  return out;
}

// ───────────────────────── 실행 꼴(spec) ─────────────────────────

/**
 * 찾은 위치를 여는 함수를 만든다. candidatesOf(runCwd, tail): 패키지 경로(`com\\example\\X.java`)가 있을 만한 전체 경로들.
 */
export function locationOpener(ph, candidatesOf) {
  /** 프로젝트 파일 목록(위치 찾기에 쓴다. 한 번 읽어 30초 동안 쓴다). */
  let files = null, filesAt = 0;
  async function projectFiles() {
    if (!files || Date.now() - filesAt > 30_000) {
      files = await ph.invoke('code_files', { root: ph.root() }).catch(() => []);
      filesAt = Date.now();
    }
    return Array.isArray(files) ? files : [];
  }
  /** 프로젝트 파일 가운데 끝이 tail(`com\example\X.java` 꼴)인 것. 시험 폴더의 것을 먼저. */
  async function findFile(tail) {
    const want = `\\${tail.toLowerCase()}`;
    const hits = (await projectFiles()).map((rel) => String(rel).replace(/\//g, '\\')).filter((rel) => `\\${rel.toLowerCase()}`.endsWith(want));
    hits.sort((a, b) => Number(/\\src\\test\\/i.test(`\\${b}`)) - Number(/\\src\\test\\/i.test(`\\${a}`)));
    return hits.length ? ph.join(ph.root(), hits[0]) : null;
  }
  return async function open(found, { runCwd, openAt, openUri }) {
    if (found.kind === 'compile') return openAt(found.path, found.line - 1, Math.max(0, found.col - 1), { tabWidth: 8 });
    let parts = found.kind === 'stack' ? found.cls.split('.') : found.cls.split('.');
    let file = found.file;
    if (found.kind === 'stack') {
      parts = parts.slice(0, -1); // 메서드 이름을 뗀다
    } else {
      file = `${parts[parts.length - 1].replace(/\$.*$/, '')}.java`;
    }
    const pkg = parts.slice(0, -1);
    const tail = [...pkg, file].join('\\');
    // ① 소스 폴더(Maven: src\main\java·src\test\java)에서 패키지 경로로
    if (pkg.length || found.kind === 'stack') {
      const candidates = candidatesOf(runCwd, tail);
      const stamps = await ph.invoke('rust_stamps', { root: ph.root(), paths: candidates }).catch(() => []);
      const hit = candidates.find((_, index) => stamps[index] != null);
      if (hit) return openAt(hit, found.line - 1, 0);
    }
    // ② 프로젝트의 파일 목록에서 이름으로(surefire 요약은 패키지가 없다)
    const byName = await findFile(tail);
    if (byName) return openAt(byName, found.line - 1, 0);
    // ③ 라이브러리: 분석 서버가 준비됐으면 스택 줄로 찾는다(줄 번호는 돌려주지 않는다: 출력의 것을 쓴다).
    const lsp = ph.lsp();
    const known = lsp?.serverCapabilities?.executeCommandProvider?.commands || [];
    if (found.kind === 'stack' && lsp && known.includes('java.project.resolveStackTraceLocation')) {
      const uri = await lsp.request('workspace/executeCommand', { command: 'java.project.resolveStackTraceLocation', arguments: [found.raw, []] }, { timeout: 20000 }).catch(() => null);
      if (typeof uri === 'string' && uri) return openUri(uri, found.line - 1);
    } else if (found.kind === 'stack' && !lsp) {
      ph.setStatus('라이브러리의 위치는 분석 서버가 준비된 뒤에 열 수 있습니다.');
      return true; // 까닭을 알렸다: "열 수 없는 위치" 글로 덮지 않는다
    }
    return false;
  };
}

/** 띄우지 못했을 때(JDK·Maven이 없음) 묻고 받는 함수를 만든다. */
export function mavenFailed(ph, deps) {
  /** Maven이 없어 띄우지 못했다: 받을지 묻고 받는다(설치 과정을 [출력]에 적는다). 설치했으면 참(같은 실행을 다시 한다). */
  return async function failed(err, { write }) {
    if (/^no-jdk/.test(err)) {
      const major = await deps.suggestJdk();
      if (!confirm(`${err.replace(/^no-jdk:\s*/, '')}\n\nEclipse Temurin ${major} JDK를 GitHub(adoptium)에서 다운로드해 SHA-256을 확인한 뒤 Cypher 폴더에 설치하고 다시 실행할까요?`)) {
        write('도구 모음의 [JDK] 버튼에서 JDK를 선택하거나 설치한 뒤 다시 실행하세요.');
        return false;
      }
      return deps.installJdk(major, (line) => write(line));
    }
    if (!/^no-maven/.test(err)) return false;
    const ok = confirm('Maven을 찾지 못했습니다(프로젝트에 mvnw.cmd가 없고 PATH에도 mvn이 없습니다).\n\nrepo.maven.apache.org에서 Maven 3.10.2(약 9MB)를 다운로드해 SHA-512를 확인한 뒤 Cypher 폴더에 설치하고 다시 실행할까요?');
    if (!ok) { write('Maven을 설치하거나 PATH에 넣은 뒤 다시 실행하세요. 빈 화면의 [도구]에서도 설치할 수 있습니다.'); return false; }
    try {
      await deps.installMaven((line) => write(line));
      write('Maven을 설치했습니다. 다시 실행합니다.');
      // [출력]은 다시 실행하며 지워지므로 상태 줄에도 남긴다.
      ph.setStatus('Maven 3.10.2를 설치했습니다(Cypher 폴더). 다시 실행합니다.');
      return true;
    } catch (e) {
      write(`Maven을 설치하지 못했습니다: ${e}`);
      return false;
    }
  };
}

/**
 * [출력] 창에 넘길 Maven의 꼴. ph: 프로필 창구(rust.js), deps: { jdk() — JAVA_HOME으로 줄 프로젝트 JDK 폴더의 약속(없으면 빈 글),
 * installJdk(major, onLine) — 약속(설치했으면 참), suggestJdk() — 권할 Temurin의 주 판의 약속, installMaven(onLine) — 약속(설치했으면 참),
 * current() — 지금 탭 { path, text } 또는 null }.
 */
export function mavenSpec(ph, deps) {
  const info = () => ph.data.info || {};
  const presets = [
    {
      id: 'run', label: '실행',
      hint: () => (info().spring_boot ? 'spring-boot:run' : 'compile exec:java'),
      async plan() {
        if (info().spring_boot) return { title: 'mvn spring-boot:run', args: ['spring-boot:run'], cwd: '', env: null };
        const cur = deps.current();
        const main = mainOf(ph, cur);
        if (main) {
          const plan = mainPlan(ph, await moduleOf(ph, cur.path), main);
          if (plan.note) ph.setStatus(plan.note);
          return plan;
        }
        ph.setStatus('지금 파일에 main 메서드가 없어 pom.xml의 exec.mainClass로 실행합니다(main이 있는 파일을 열거나 ▶를 누르세요).');
        return { title: 'mvn compile exec:java', args: ['compile', 'exec:java'], cwd: '', env: null };
      },
    },
    { id: 'test', label: '테스트', args: ['test'] },
    { id: 'compile', label: '컴파일', args: ['compile'] },
    { id: 'package', label: '패키지', args: ['package'] },
    { id: 'clean', label: 'clean', args: ['clean'] },
  ];

  /** 모듈 폴더들(프로젝트 폴더와 pom의 모듈). */
  const bases = (runCwd) => {
    const root = ph.root();
    const list = [runCwd, root, ...(Array.isArray(info().modules) ? info().modules.map((m) => ph.join(root, String(m))) : [])];
    return [...new Set(list.filter(Boolean).map((b) => ph.norm(b)))];
  };
  const open = locationOpener(ph, (runCwd, tail) => bases(runCwd).flatMap((base) => [ph.join(base, `src\\main\\java\\${tail}`), ph.join(base, `src\\test\\java\\${tail}`)]));
  const failed = mavenFailed(ph, deps);
  return {
    program: 'mvn',
    label: 'Java 프로젝트',
    presets,
    placeholder: 'Maven 인자 (예: verify -DskipTests)',
    argsTip: 'Maven(mvnw·mvn) 뒤에 붙일 인자. 명령 해석기를 거치므로 % ^ ! " & | < > ( ) 는 쓸 수 없습니다. Enter: 실행',
    emptyHint: 'Maven 인자를 입력하세요(예: verify -DskipTests).',
    stopTip: '실행 중인 Maven과 Maven이 실행한 프로그램(Spring Boot 앱 등)을 모두 중지합니다 (Shift+F5)',
    strip: /^(?:\.[\\/])?mvnw?(?:\.cmd)?$/i,
    start: async (invoke, base) => invoke('java_run_start', {
      root: base.root, cwd: base.cwd, jdk: (await deps.jdk()) || null, args: base.args, cols: base.cols, rows: base.rows, onOutput: base.onOutput,
    }),
    findLocations: findMavenLocations,
    open,
    runnablePlan: (runnable, setStatus) => {
      const plan = runnable?.java;
      if (!plan || !Array.isArray(plan.args) || !plan.args.length) { setStatus(`실행할 Maven 명령이 없습니다: ${runnable?.label || ''}`); return null; }
      if (plan.note) setStatus(String(plan.note));
      return { title: String(plan.title || runnable.title || ''), args: plan.args.map(String), cwd: typeof plan.cwd === 'string' ? plan.cwd : '', env: null };
    },
    failed,
  };
}
