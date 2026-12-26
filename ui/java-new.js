// Java 프로젝트의 [새 프로젝트…]: Maven 템플릿(앱이 파일을 쓴다), Spring Boot(start.spring.io에서 zip을 받아 앱이 푼다), 순수 자바(src\Main.java).
//
// - Maven: 그룹(groupId)·이름(artifactId)·패키지·자바 판 → java_new_project. pom.xml(JUnit 5, exec.mainClass), App.java, AppTest.java, .gitignore.
// - Spring Boot: 이 칸을 고를 때 start.spring.io의 메타데이터(java_initializr_meta)를 받는다. Spring Boot 판·자바 판·패키징·설정 파일 형식·
//   의존성은 메타데이터에 있는 것만 고르게 한다(앱도 다시 검사한다). [만들기]에서 java_initializr_create가 zip을 받아 경로를 검사하며 푼다.
// - 여기서 만든 프로젝트는 묻지 않고 신뢰한다(host.openProject의 created). 위쪽 폴더에 신뢰하지 않은 Maven 설정이 있으면 묻는다.
// 서버가 준 글(의존성 이름·설명)은 textContent로만 넣는다.

import { cleanPath } from './empty.js';

const MAVEN_ID = /^[A-Za-z0-9_.-]+$/;
const PACKAGE = /^[A-Za-z_$][A-Za-z0-9_$]*(\.[A-Za-z_$][A-Za-z0-9_$]*)*$/;
const KEYWORDS = new Set(('abstract assert boolean break byte case catch char class const continue default do double else enum extends final finally float for goto if '
  + 'implements import instanceof int interface long native new package private protected public return short static strictfp super switch synchronized this throw '
  + 'throws transient try void volatile while true false null _').split(' '));

/** groupId·artifactId에서 기본 패키지(start.spring.io와 같이: 쓸 수 없는 글자는 빼고 소문자로). 앱의 default_package와 같다. */
export function defaultPackage(group, artifact) {
  const clean = (text) => String(text).split('.')
    .map((part) => part.replace(/[^A-Za-z0-9_]/g, '').toLowerCase())
    .filter(Boolean)
    .map((part) => (/^\d/.test(part) || KEYWORDS.has(part) ? `_${part}` : part))
    .join('.');
  return [clean(group), clean(artifact)].filter(Boolean).join('.');
}

/** 화면에서 먼저 보는 검사(앱이 다시 검사한다). 문제가 있으면 그 글. */
function problemOf({ group, artifact, pkg }) {
  if (!group) return '그룹(groupId)을 입력하세요.';
  if (!MAVEN_ID.test(group) || /^\.|\.$|\.\./.test(group)) return '그룹에는 영문·숫자·.·-·_만 쓸 수 있습니다(.는 글자 사이에만).';
  if (!artifact) return '이름(artifactId)을 입력하세요.';
  if (!MAVEN_ID.test(artifact) || /^\.|\.$|\.\./.test(artifact)) return '이름에는 영문·숫자·.·-·_만 쓸 수 있습니다.';
  if (!pkg) return '패키지를 입력하세요.';
  if (!PACKAGE.test(pkg)) return '패키지 이름이 올바르지 않습니다(점으로 나눈 부분마다 영문으로 시작하고 영문·숫자·_만 사용).';
  const reserved = pkg.split('.').find((part) => KEYWORDS.has(part));
  if (reserved) return `패키지 이름에 자바 예약어를 쓸 수 없습니다: ${reserved}`;
  return '';
}

// ───────── Spring Boot 판 범위(의존성의 versionRange) ─────────

/** 판을 견줄 꼴로: [주, 부, 수, 등급(정식 4 · RC 3 · M 2 · SNAPSHOT 1), 등급 번호]. */
function versionKey(text) {
  const m = /^(\d+)(?:\.(\d+))?(?:\.(\d+))?(?:[.-]?([A-Za-z]+)(\d*))?/.exec(String(text || '').trim());
  if (!m) return null;
  const tag = (m[4] || '').toUpperCase();
  const rank = !tag || tag === 'RELEASE' || tag === 'FINAL' ? 4 : tag === 'RC' ? 3 : tag === 'M' ? 2 : tag === 'SNAPSHOT' || tag === 'BUILD' ? 1 : 0;
  return [Number(m[1]), Number(m[2] || 0), Number(m[3] || 0), rank, Number(m[5] || 0)];
}
function compareVersion(a, b) {
  for (let i = 0; i < 5; i += 1) if (a[i] !== b[i]) return a[i] - b[i];
  return 0;
}
/** 판이 Maven 범위(`[3.5.0,4.1.0-M1)`, `3.5.0` = 그 판 이상) 안인지. 읽지 못하는 범위는 된다고 본다(앱·서버가 다시 거른다). */
export function inRange(version, range) {
  const v = versionKey(version);
  if (!v || !range) return true;
  const text = String(range).trim();
  const m = /^([[(])\s*([^,]*?)\s*,\s*([^,]*?)\s*([\])])$/.exec(text);
  if (!m) {
    const min = versionKey(text);
    return !min || compareVersion(v, min) >= 0;
  }
  const low = m[2] ? versionKey(m[2]) : null, high = m[3] ? versionKey(m[3]) : null;
  if (low) { const c = compareVersion(v, low); if (c < 0 || (c === 0 && m[1] === '(')) return false; }
  if (high) { const c = compareVersion(v, high); if (c > 0 || (c === 0 && m[4] === ')')) return false; }
  return true;
}

let metaCache = null; // 받은 메타데이터(앱도 한 시간 동안 기억한다)

/**
 * 새 프로젝트 칸을 빈 화면의 상자에 그린다. host: 프로필 창구(rust.js의 ph), opts: { tools(opts) — java_tools의 약속 }.
 */
export function showNewJavaProject(host, box, opts) {
  const { make, button, invoke, item } = host;
  const form = make('div', 'rust-form java-form');
  const field = (label, input, extra) => {
    const row = make('label', 'rust-field');
    row.append(make('span', '', label), input);
    if (extra) row.append(extra);
    return row;
  };
  const text = (value, placeholder = '') => {
    const input = make('input');
    Object.assign(input, { value, placeholder, spellcheck: false, autocomplete: 'off' });
    return input;
  };
  const select = () => make('select', 'java-select');
  const fillSelect = (node, list, wanted) => {
    node.replaceChildren(...list.map(([value, label]) => {
      const option = make('option', '', label);
      option.value = value;
      return option;
    }));
    if (list.some(([value]) => value === wanted)) node.value = wanted;
  };

  // 종류
  const kinds = make('div', 'rust-field rust-kinds');
  const radio = (value, label, checked) => {
    const wrap = make('label');
    const input = make('input');
    Object.assign(input, { type: 'radio', name: `java-kind-${item.key}`, value, checked });
    input.onchange = () => switchKind();
    wrap.append(input, ` ${label}`);
    return wrap;
  };
  kinds.append(make('span', '', '종류'), radio('maven', 'Maven', true), radio('spring', 'Spring Boot', false), radio('plain', '순수 자바', false));

  const $group = text('com.example');
  const $artifact = text('', 'demo');
  const $package = text('', 'com.example.demo');
  let packageEdited = false;
  const $parent = text(item.cwd || '');
  const browse = button('찾아보기…', '만들 위치 선택', async () => {
    const picked = await invoke('pick_folder', { start: $parent.value || item.cwd || '', title: '새 프로젝트를 만들 폴더' }).catch(() => null);
    if (picked) { $parent.value = picked; preview(); }
  });
  const $java = select();
  const git = make('label', 'rust-field');
  const $git = make('input');
  Object.assign($git, { type: 'checkbox', checked: true });
  git.append(make('span', '', ''), $git, ' git 저장소 만들기');

  // Spring Boot만
  const spring = make('div', 'java-spring');
  spring.hidden = true;
  const springNote = make('div', 'rust-dim java-note', '');
  const $boot = select();
  const $packaging = select();
  const $config = select();
  const $search = text('', '의존성 검색 (예: web, jpa, lombok)');
  const depsEl = make('div', 'java-deps');
  const picked = new Set();
  const $picked = make('div', 'rust-dim java-picked');
  const springFields = make('div');
  springFields.append(field('Spring Boot', $boot), field('패키징', $packaging), field('설정 파일', $config), field('의존성', $search), depsEl, $picked);
  spring.append(springNote, springFields);

  // Maven·Spring Boot만
  const groupRow = field('그룹', $group), packageRow = field('패키지', $package), javaRow = field('자바', $java);
  const where = make('div', 'rust-form-where');
  const message = make('div', 'rust-form-msg');
  const create = button('만들기', '', () => submit());
  const cancel = button('취소', '', () => host.renderEmpty());
  const actions = make('div', 'empty-actions');
  actions.append(create, cancel);
  form.append(make('div', 'empty-title', '새 Java 프로젝트'), kinds, groupRow, field('이름', $artifact), packageRow,
    field('위치', $parent, browse), javaRow, spring, git, where, actions, message);

  const kind = () => form.querySelector(`input[name="java-kind-${item.key}"]:checked`)?.value || 'maven';
  const values = () => ({
    group: $group.value.trim(),
    artifact: $artifact.value.trim(),
    pkg: $package.value.trim(),
    parent: host.norm(cleanPath($parent.value)),
  });
  function preview() {
    const { artifact, parent } = values();
    if (!packageEdited) $package.value = artifact ? defaultPackage($group.value.trim(), artifact) : '';
    where.textContent = artifact && parent ? `만들 폴더: ${host.join(parent, artifact)}` : '';
  }
  $group.oninput = preview;
  $artifact.oninput = preview;
  $parent.oninput = preview;
  $package.oninput = () => { packageEdited = !!$package.value.trim(); };
  const onEnter = (ev) => { if (ev.key === 'Enter' && !ev.isComposing && ev.keyCode !== 229) { ev.preventDefault(); submit(); } };
  for (const input of [$group, $artifact, $package, $parent]) input.addEventListener('keydown', onEnter);
  $search.addEventListener('keydown', (ev) => { if (ev.key === 'Enter' && !ev.isComposing && ev.keyCode !== 229) ev.preventDefault(); });

  // 자바 판: Maven은 8·11·17·21·25와 찾은 JDK의 판(처음 값은 JDK가 있는 LTS 가운데 가장 새 것), Spring Boot는 메타데이터의 것.
  let jdkMajors = [];
  let javaPicked = ''; // 사용자가 고른 판: 목록을 다시 채워도 그대로 둔다
  $java.onchange = () => { javaPicked = $java.value; };
  const keepJava = () => { if (javaPicked && [...$java.options].some((option) => option.value === javaPicked)) $java.value = javaPicked; };
  function fillJava() {
    const top = Math.max(0, ...jdkMajors);
    if (kind() === 'spring' && metaCache) {
      const list = metaCache.java.values.map((v) => [v.id, v.name]);
      const fits = list.map(([id]) => Number(id)).filter((n) => !top || n <= top).sort((a, b) => b - a);
      fillSelect($java, list, String(fits[0] ?? metaCache.java.default ?? ''));
      keepJava();
      return;
    }
    const lts = [25, 21, 17, 11, 8];
    const list = [...new Set([...lts, ...jdkMajors])].sort((a, b) => b - a);
    const first = lts.find((n) => jdkMajors.includes(n)) ?? lts.find((n) => n <= top) ?? 17;
    fillSelect($java, list.map((n) => [String(n), jdkMajors.includes(n) || !jdkMajors.length ? String(n) : `${n} (JDK 없음)`]), String(first));
    keepJava();
  }
  Promise.resolve(opts.tools()).then((found) => { jdkMajors = [...new Set((found?.jdks || []).filter((jdk) => jdk.compiler && jdk.major >= 8).map((jdk) => jdk.major))]; fillJava(); }).catch(() => {});

  function renderDeps() {
    depsEl.replaceChildren();
    if (!metaCache) return;
    const query = $search.value.trim().toLowerCase();
    const boot = $boot.value;
    let shown = 0;
    for (const group of metaCache.dependencies) {
      const rows = group.values.filter((dep) => !query || `${dep.id} ${dep.name} ${dep.description}`.toLowerCase().includes(query));
      if (!rows.length) continue;
      depsEl.append(make('div', 'java-dep-group', group.name));
      for (const dep of rows) {
        if (shown >= 300) break;
        shown += 1;
        const ok = inRange(boot, dep.version_range);
        const row = make('label', `java-dep${ok ? '' : ' off'}`);
        const check = make('input');
        Object.assign(check, { type: 'checkbox', checked: picked.has(dep.id), disabled: !ok });
        check.onchange = () => { if (check.checked) picked.add(dep.id); else picked.delete(dep.id); showPicked(); };
        row.append(check, make('b', '', dep.name), make('span', '', dep.description));
        row.title = ok ? `${dep.id}${dep.version_range ? `\nSpring Boot ${dep.version_range}` : ''}` : `이 Spring Boot 버전에서는 쓸 수 없습니다(지원 버전: ${dep.version_range})`;
        depsEl.append(row);
      }
    }
    if (!shown) depsEl.append(make('div', 'rust-dim java-note', '검색 결과가 없습니다.'));
  }
  function showPicked() {
    const names = [];
    for (const group of metaCache?.dependencies || []) for (const dep of group.values) if (picked.has(dep.id)) names.push(dep.name);
    $picked.textContent = names.length ? `선택한 의존성: ${names.join(', ')}` : '선택한 의존성: 없음';
  }
  $search.oninput = renderDeps;
  $boot.onchange = () => {
    // 고른 판에서 쓸 수 없게 된 의존성은 뺀다.
    for (const group of metaCache?.dependencies || []) for (const dep of group.values) if (picked.has(dep.id) && !inRange($boot.value, dep.version_range)) picked.delete(dep.id);
    renderDeps();
    showPicked();
  };

  let loading = null;
  async function loadMeta() {
    if (metaCache) return metaCache;
    springNote.textContent = 'start.spring.io에서 Spring Boot 버전과 의존성 목록을 불러오는 중…';
    springFields.hidden = true;
    loading ??= invoke('java_initializr_meta', { fresh: false }).finally(() => { loading = null; });
    try {
      metaCache = await loading;
    } catch (err) {
      springNote.textContent = `start.spring.io의 목록을 불러오지 못했습니다: ${err}`;
      return null;
    }
    return metaCache;
  }
  async function switchKind() {
    const isSpring = kind() === 'spring', isPlain = kind() === 'plain';
    spring.hidden = !isSpring;
    for (const row of [groupRow, packageRow, javaRow]) row.hidden = isPlain;
    create.title = isSpring ? 'start.spring.io에서 프로젝트를 다운로드해 만들기' : isPlain ? 'src\\Main.java가 든 폴더 만들기(빌드 도구 없음)' : 'Maven 템플릿으로 만들기';
    message.textContent = '';
    if (!isSpring) { fillJava(); return; }
    const meta = await loadMeta();
    if (!meta || kind() !== 'spring') { fillJava(); return; }
    springNote.textContent = '[만들기]를 누르면 start.spring.io에 그룹·이름·패키지·선택한 의존성을 보내 프로젝트(zip)를 다운로드합니다.';
    springFields.hidden = false;
    fillSelect($boot, meta.boot.values.map((v) => [v.id, v.name]), $boot.value || meta.boot.default || '');
    fillSelect($packaging, meta.packaging.values.map((v) => [v.id, v.name]), $packaging.value || meta.packaging.default || 'jar');
    fillSelect($config, meta.config.values.map((v) => [v.id, v.name]), $config.value || meta.config.default || 'properties');
    fillJava();
    renderDeps();
    showPicked();
  }

  async function submit() {
    const v = values();
    const isPlain = kind() === 'plain';
    const problem = isPlain && !v.artifact ? '이름을 입력하세요.' : problemOf(isPlain ? { ...v, group: 'a', pkg: 'a' } : v);
    if (problem) { message.textContent = problem; return; }
    if (!host.absolute(v.parent)) { message.textContent = '위치는 전체 경로로 입력하세요.'; $parent.focus(); return; }
    const isSpring = kind() === 'spring';
    if (isSpring && !metaCache) { message.textContent = 'start.spring.io의 목록을 불러온 뒤에 만들 수 있습니다.'; return; }
    create.disabled = true;
    create.textContent = isSpring ? '다운로드 중…' : '만드는 중…';
    message.textContent = '';
    try {
      const made = isSpring
        ? await invoke('java_initializr_create', {
          parent: v.parent, boot: $boot.value, java: $java.value, group: v.group, artifact: v.artifact, package: v.pkg,
          packaging: $packaging.value, config: $config.value, dependencies: [...picked], vcs: $git.checked,
        })
        : isPlain ? await invoke('java_new_plain', { parent: v.parent, name: v.artifact, vcs: $git.checked })
        : await invoke('java_new_project', { parent: v.parent, group: v.group, artifact: v.artifact, package: v.pkg, java: Number($java.value), vcs: $git.checked });
      if (made.note) host.setStatus(made.note);
      await host.openProject(made.path, { created: true });
    } catch (err) {
      message.textContent = String(err);
      create.disabled = false;
      create.textContent = '만들기';
    }
  }

  box.replaceChildren(form);
  fillJava();
  switchKind();
  $artifact.focus();
}
