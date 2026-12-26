// Java 프로젝트 가운데 Maven이 아닌 것(순수 자바·Eclipse·Gradle): 종류, 이름표와 안내, 실행 꼴(JDK로 바로), 출력의 javac 위치.
//
// - 종류와 구성은 앱이 알아본다(java_project_info의 kind·label·layout, java_plain.rs). layout: { sources: [{ path, relative, test }], libraries,
//   outputs, encoding, web, web_root, context_root, web_version, runtime, needs_servlet, unresolved, tests }.
// - 웹 프로젝트를 톰캣에 올리는 것은 java-tomcat.js. 여기의 실행·분석도 고른 톰캣의 서블릿 API를 쓴다(deps.tomcat).
// - 실행은 java_direct_start: javac로 컴파일한 뒤 java로 돌린다(산출물은 %LOCALAPPDATA%\cypher\java-run). 인자는
//   `--compile` | `--test 클래스[#메서드]` | `[-encoding 이름] [자바 선택 사항] main클래스 인자…`.
// - Gradle은 편집만 한다.

import { findMavenLocations, locationOpener, mainOf, mavenFailed } from './java-run.js';

const lower = (path) => String(path || '').replace(/\//g, '\\').replace(/\\+$/, '').toLowerCase();

export const kindOf = (ph) => ph.data.info?.kind || 'maven';
export const layoutOf = (ph) => ph.data.info?.layout || null;
/** JDK로 바로 컴파일·실행하는 프로젝트인지(순수 자바·Eclipse). */
export const isDirect = (ph) => kindOf(ph) !== 'maven';

/** 편집만 하는 까닭(없으면 빈 글). */
export const editOnlyOf = (info) => (info.kind === 'gradle' ? 'Gradle 프로젝트는 아직 분석·실행하지 않습니다(편집만).' : '');

/** 나무에서 흐리게 보일 폴더: 앱이 알아본 산출물 폴더(bin, build\classes, WEB-INF\classes …). 여러 폴더를 한 줄로 이은 이름(`build/classes`)도 본다. */
export function isOutput(entry, { dir, root, data }) {
  const outputs = data?.info?.layout?.outputs;
  if (!Array.isArray(outputs) || !outputs.length || !dir || !root) return false;
  const at = lower(`${dir}\\${entry.name}`), base = `${lower(root)}\\`;
  return at.startsWith(base) && outputs.some((out) => { const o = lower(out); const rel = at.slice(base.length); return rel === o || rel.startsWith(`${o}\\`); });
}

/** 준비됨 표시에 덧붙일 것: 풀지 못한 라이브러리, 서블릿 API. 없으면 null. */
export function layoutWarning(ph) {
  const layout = layoutOf(ph);
  if (!layout) return null;
  const lines = [];
  if (layout.needs_servlet && !ph.data.launchedTomcat) lines.push('서블릿 API(톰캣의 servlet-api.jar)가 없어 javax.servlet·jakarta.servlet을 쓰는 코드가 오류로 보이고 컴파일되지 않습니다. 도구 모음의 [톰캣] 버튼에서 선택하거나 설치하세요.');
  if (layout.unresolved?.length) lines.push(`찾지 못한 것: ${layout.unresolved.join(', ')}. 이것을 쓰는 코드는 오류로 표시됩니다.`);
  if (!lines.length) return null;
  return { text: layout.unresolved?.length ? '분석 준비됨(빠진 라이브러리 있음)' : '분석 준비됨(서블릿 API 없음)', tip: lines.join('\n') };
}

/** ▶의 실행 꼴. tests: 돌릴 수 있는 테스트('junit5' | 'junit4' | ''). */
export function directPlans(ph) {
  return {
    tests: layoutOf(ph)?.tests || '',
    main: ({ fqn, name }) => ({ title: `실행: ${name}`, args: [fqn], cwd: '', env: null }),
    test: ({ fqn, name }, method = '') => ({ title: method ? `테스트: ${name}.${method}` : `테스트: ${name} 전체`, args: ['--test', method ? `${fqn}#${method}` : fqn], cwd: '', env: null }),
  };
}

// javac: `C:\p\src\X.java:12: error: …`, `…:12: 오류: …`, `…:12: warning: …`. 경로의 길이는 500자까지만 본다.
const JAVAC = /([A-Za-z]:[\\/][^:*?"<>|\r\n]{1,500}?\.java):(\d+)(?=: )/d;

// JUnit 5의 ConsoleLauncher는 스택 줄에 `at`을 적지 않는다: `       com.x.StartTest.둘(StartTest.java:17)`.
const FRAME = /^\s+(?:[\w.$@-]{1,100}\/{1,2})?((?:[\p{L}_$][\p{L}\p{N}_$]*\.)+[\p{L}\p{N}_$<>]+)\(([^()\\/:\s]{1,200}\.java):(\d+)\)\s*$/du;

/** [출력] 창에 넘길 꼴(순수 자바·Eclipse). deps는 mavenSpec과 같다. */
export function directSpec(ph, deps) {
  let copies = []; // 인코딩이 달라 사본으로 컴파일한 폴더들: [사본, 원래]
  const mainPlan = () => {
    const main = mainOf(ph, deps.current());
    return main ? directPlans(ph).main(main) : { error: '지금 파일에 main 메서드가 없습니다. main이 있는 파일을 열거나 ▶를 누르세요.' };
  };
  const presets = [
    { id: 'run', label: '실행', hint: () => '지금 파일의 main', plan: async () => mainPlan() },
    { id: 'compile', label: '컴파일', hint: () => '모든 소스', plan: async () => ({ title: '컴파일', args: ['--compile'], cwd: '', env: null }) },
  ];
  const openFound = locationOpener(ph, (_cwd, tail) => (layoutOf(ph)?.sources || []).map((source) => ph.join(source.path, tail)));
  return {
    program: 'java',
    presets,
    placeholder: 'main 클래스와 인자 (예: com.example.Main 하나 둘)',
    argsTip: '모든 소스를 컴파일한 뒤 실행할 main 클래스와 인자. 앞에 자바 옵션(-Xmx1g, -Dkey=값)이나 소스 인코딩(-encoding MS949)을 입력할 수 있습니다. % ^ ! " & | < > ( ) 는 쓸 수 없습니다. Enter: 실행',
    emptyHint: '실행할 main 클래스를 입력하세요(예: com.example.Main).',
    stopTip: '실행 중인 프로그램을 중지합니다 (Shift+F5)',
    strip: /^java(?:\.exe)?$/i,
    start: async (invoke, base) => {
      const started = await invoke('java_direct_start', { root: base.root, jdk: (await deps.jdk()) || null, tomcat: (await deps.tomcat()) || null, args: base.args, cols: base.cols, rows: base.rows, onOutput: base.onOutput });
      copies = Array.isArray(started.copies) ? started.copies : [];
      return started;
    },
    findLocations(text) {
      const m = JAVAC.exec(text);
      const found = m?.indices ? [{ start: m.indices[1][0], end: m.indices[2][1], kind: 'javac', path: m[1].replace(/\//g, '\\'), line: Number(m[2]), col: 1 }] : [];
      const frame = found.length ? null : FRAME.exec(text);
      if (frame?.indices) return Number(frame[3]) > 0 ? [{ start: frame.indices[1][0], end: frame.indices[0][1] - (text.length - text.trimEnd().length), kind: 'stack', cls: frame[1], file: frame[2], line: Number(frame[3]), col: 1, raw: `at ${text.trim()}` }] : [];
      return [...found, ...findMavenLocations(text).filter((f) => f.kind === 'stack' && !found.some((o) => f.start < o.end && o.start < f.end))].filter((f) => f.line > 0);
    },
    async open(found, tools) {
      if (found.kind !== 'javac') return openFound(found, tools);
      const copy = copies.find(([from]) => lower(found.path).startsWith(`${lower(from)}\\`));
      return tools.openAt(copy ? ph.join(copy[1], found.path.slice(copy[0].length + 1)) : found.path, found.line - 1, 0);
    },
    runnablePlan: (runnable, setStatus) => {
      const plan = runnable?.java;
      if (!plan || !Array.isArray(plan.args) || !plan.args.length) { setStatus(`실행할 것이 없습니다: ${runnable?.label || ''}`); return null; }
      return { title: String(plan.title || ''), args: plan.args.map(String), cwd: '', env: null };
    },
    failed: mavenFailed(ph, deps),
  };
}

/** 프로젝트를 연 뒤 정해지는 종류에 따라 고르는 꼴: 읽을 때마다 지금 종류의 것을 준다. */
export function specByKind(ph, maven, direct) {
  const spec = {};
  for (const key of new Set([...Object.keys(maven), ...Object.keys(direct)])) {
    Object.defineProperty(spec, key, { enumerable: true, get: () => (isDirect(ph) ? direct : maven)[key] ?? maven[key] });
  }
  return spec;
}
