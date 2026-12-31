// 부가 화면: 떠 있는 창(자주 쓰는 지시·도움말), 오른쪽 클릭 메뉴, 변경 내용 옆 창.
// main.js가 initExtras()로 필요한 함수들을 넘겨준다.

import { saveLocal } from './closed.js';

const $ = (id) => document.getElementById(id);
let api = null; // { invoke, make, ask, setStatus, getActive, getFolder, focusActive, newSession, pasteText, label }

export function initExtras(given) {
  api = given;
  $('popup-close').onclick = () => $('popup').close();
  $('diff-close').onclick = () => toggleDiff(false);
  $('diff-refresh').onclick = () => loadDiff();
  initDiff();
  document.addEventListener('mousedown', (ev) => {
    if (!$('menu').hidden && !$('menu').contains(ev.target)) hideMenu();
  }, true);
  // 메뉴를 눌러도 초점은 하던 곳(터미널, 그림 등)에 그대로 둔다. 고른 뒤 바로 키보드로 이어서 쓸 수 있다.
  $('menu').addEventListener('mousedown', (ev) => ev.preventDefault());
  // Esc: 메뉴 닫기.
  document.addEventListener('keydown', (ev) => {
    if (ev.key !== 'Escape' || $('menu').hidden) return;
    ev.preventDefault();
    ev.stopPropagation();
    hideMenu();
  }, true);
  window.addEventListener('blur', hideMenu);
  // 업데이트 설치의 진행(내려받은 양, 단계). 업데이트 창이 열려 있으면 그 창이 그린다.
  api.listen?.('update-progress', ({ payload }) => {
    lastProgress = payload;
    progressSink?.(payload);
  });
}

// ───────────────────────── 떠 있는 창 ─────────────────────────

/** 제목과 내용으로 창을 띄운다. 닫는 함수를 돌려준다. */
export function openPopup(title, nodes) {
  const dialog = $('popup');
  $('popup-title').textContent = title;
  $('popup-body').replaceChildren(...nodes);
  dialog.onclose = () => api.focusActive();
  if (!dialog.open) dialog.showModal();
  return () => dialog.close();
}


// ───────────────────────── 자주 쓰는 지시 ─────────────────────────

const SNIPPET_KEY = 'cypher.snippets';

function loadSnippets() {
  let list = [];
  try { list = JSON.parse(localStorage.getItem(SNIPPET_KEY) || '[]'); } catch { /* 깨진 기록은 버린다 */ }
  // 목록이 아닌 값이 적혀 있거나 글이 아닌 것이 섞여 있어도 창은 열려야 한다.
  return Array.isArray(list) ? list.filter((text) => typeof text === 'string' && text) : [];
}

function saveSnippets(list) {
  if (!saveLocal(SNIPPET_KEY, JSON.stringify(list))) api.setStatus('저장 공간이 가득 차 자주 쓰는 프롬프트를 저장하지 못했습니다.');
}

/** 저장해 둔 지시를 보여 준다. 누르면 활성 세션 입력창에 넣는다(보내지는 않는다). */
export function showSnippets() {
  const { make } = api;
  const list = loadSnippets();
  const rows = list.map((text, index) => {
    const row = make('div', 'row');
    const use = make('button', 'row-title', text);
    use.title = '세션 입력창에 넣기';
    use.onclick = () => { close(); api.pasteText(text); };
    const remove = make('button', 'close', '×');
    remove.title = '삭제';
    remove.onclick = () => { list.splice(index, 1); saveSnippets(list); showSnippets(); };
    row.append(use, remove);
    return row;
  });
  const add = make('button', 'row add', '+ 새 프롬프트 저장');
  add.onclick = async () => {
    close();
    const text = await api.ask('저장할 프롬프트', '예: 테스트 돌리고 실패한 것만 고쳐줘');
    if (text) { list.push(text); saveSnippets(list); }
    showSnippets();
  };
  const note = make('p', 'note', list.length ? '' : '자주 쓰는 프롬프트를 저장해 두면 클릭 한 번으로 입력합니다.');
  const close = openPopup('자주 쓰는 프롬프트', [...rows, note, add]);
}

const HELP = [
  ['워크스페이스 없이', '[+ 워크스페이스] 옆의 작은 +: 바로 세션·항목 열기(목록 맨 위에 놓임) · 항목 오른쪽 클릭: 워크스페이스로 옮기기'],
  ['워크스페이스', '사이드바 위의 [+ 워크스페이스]로 만들기(폴더는 나중에 바꿀 수 없음) · 이름 줄의 +: 세션·항목 추가 · [폴더]: 탐색기에서 열기 · 오른쪽 클릭: 폴더 열기·이름 바꾸기·템플릿으로 저장·삭제'],
  ['Ctrl+Shift+T·D', '새 세션 (SSH 세션을 보고 있고 마지막에 연 것이 SSH면 그 연결을 옆 탭으로 복제) · 화면 분할: 항목이나 SSH 탭을 화면 가장자리로 끌어다 놓기'],
  ['Ctrl+Shift+W', '세션 닫기'],
  ['Ctrl+Shift+X', '화면에서 숨기기 (세션은 유지)'],
  ['Ctrl+Tab', '다음 세션 (Shift: 이전)'],
  ['Ctrl+Shift+←/→', '나란히 보이는 창 사이 이동'],
  ['Ctrl+Shift+0~9', '북마크: 지금 항목에 숫자 붙이기 (다시 누르면 해제)'],
  ['Ctrl+0~9', '북마크로 이동'],
  ['Ctrl+Shift+N', '다음 대기 세션으로 이동'],
  ['Ctrl+Shift+K', '빠른 이동: 항목·명령 검색 (초성 가능: ㄱㅈ → 결제 · 열자마자 Enter: 바로 전 항목)'],
  ['Ctrl+Shift+R', '가장 나중에 닫은 항목 다시 열기'],
  ['Ctrl+Shift+F', '화면에서 찾기 (Alt+C: 대/소문자 구분 · Alt+X: 정규식)'],
  ['Ctrl+Shift+A', '알림 기록'],
  ['Ctrl+Shift+J', '사이드바 접기/펼치기 (사이드바 위쪽의 « 버튼)'],
  ['Ctrl+Shift+G', '변경 내용 패널 · 줄을 선택하고(Shift+클릭: 범위) 의견을 입력한 뒤 Enter: Claude 세션 입력창에 넣기 · 파일 오른쪽 클릭: 되돌리기 · [커밋…]: 선택한 파일만 커밋'],
  ['Ctrl+Shift+P', '자주 쓰는 프롬프트'],
  ['Ctrl+Shift+O', '새 사이트 항목(브라우저)'],
  ['Ctrl+Shift+H', '새 HTTP 항목'],
  ['Ctrl+Shift+M', '새 메모 항목'],
  ['Ctrl+Shift+E', '프롬프트 편집기 (SSH 세션 제외) · Ctrl+Enter: 입력창에 넣기 · Alt+↑/↓: 보낸 프롬프트 기록'],
  ['메모: Ctrl+F / Ctrl+R', '찾기 / 바꾸기 (Alt+C 대/소문자, Alt+O 단어, Alt+X 정규식)'],
  ['메모: Ctrl+S / Ctrl+O', '저장 / 열기 · Ctrl+G: 줄로 이동 · F5: 시간/날짜 · Alt+Z: 줄 바꿈'],
  ['이미지: F / 1 / + / -', '창에 맞춤 / 실제 크기 / 확대 / 축소 · Alt(또는 Ctrl)+휠: 확대·축소 · 드래그: 이동'],
  ['이미지: 휠, ←/→', '이전·다음 이미지 · I: 정보 · Ctrl+C: 복사 · Ctrl+S: 저장 · Ctrl+V: 붙여넣기'],
  ['문서: Ctrl+F / Alt+←', '찾기 / 이전 문서로 · Ctrl+휠, Ctrl+더하기/빼기/0: 글자 크기'],
  ['TODO', 'Space: 체크 · Enter·F2: 편집 · Ctrl+Enter: 아래에 추가 · Tab/Shift+Tab: 들여쓰기/내어쓰기 · Alt+↑/↓·이름 드래그: 옮기기 · Delete: 삭제 · N: 노트 · Ctrl+Z/Y: 되돌리기 · Ctrl+E: 텍스트로 편집'],
  ['명령', 'Enter·Ctrl+Enter: 실행 · [■ 중지]: 프로세스 종료 · [Claude에 넣기]: 명령과 출력 끝부분을 세션 입력창에'],
  ['표', '열 이름 클릭: 정렬 · Ctrl+F: 필터 · 셀 클릭: 전체 값 보기 · 방향키: 셀 이동 · Ctrl+C: 셀 복사 · Ctrl+O: 다른 파일'],
  ['코드: Ctrl+클릭 / F12', '정의로 이동 (Ctrl+B) · Ctrl+Alt+B: 구현으로 이동 · Alt+F7: 사용처 찾기 · Alt+←/→(마우스 뒤로·앞으로 버튼): 뒤로·앞으로'],
  ['코드: F8 · [비교]', '바뀐 파일 비교 보기 ↔ 코드 보기 · Ctrl+클릭: 그 줄을 코드에서 보기'],
  ['코드: F7 / Shift+F7', '다음·이전 바뀐 곳으로 (git 기준)'],
  ['코드: Ctrl+P / Ctrl+T', '파일 찾기(이름:줄 번호) / 심벌 찾기(머리글자 가능: gU → getUser) · Ctrl+F12: 파일 구조 · Ctrl+G: 줄로 이동'],
  ['코드: Ctrl+F / Ctrl+Shift+F', '이 파일에서 찾기 / 프로젝트 전체에서 찾기 · Ctrl+휠: 코드 글자 크기'],
  ['Rust·Java 프로젝트: F12 / Ctrl+Alt+B', '정의로 이동(Ctrl+클릭) / 구현으로 이동 · Ctrl+Shift+F12: 타입 정의로 이동 · Alt+F7·Shift+F12: 사용처 찾기 · Alt+←/→: 뒤로·앞으로'],
  ['Rust·Java 프로젝트: Ctrl+P / Ctrl+T', '파일 찾기 / 심벌 찾기 · Ctrl+F12: 이 파일의 구조 · Ctrl+G: 줄로 이동 · F8, Shift+F8: 다음·이전 문제'],
  ['Rust·Java 프로젝트: F2 / Alt+Enter', '이름 바꾸기 / 빠른 수정(💡) · Shift+Alt+F: 서식 지정 · Ctrl+Space: 자동 완성 · Ctrl+Shift+Space: 매개변수 정보 · Ctrl+S: 저장'],
  ['Rust 프로젝트: F5 / Shift+F5', '선택한 실행 구성으로 cargo 실행(실행·테스트·검사·빌드·직접 입력) / 중지 · 줄 번호 옆 ▶: 그 테스트·main만 실행 · 출력의 위치(src\\main.rs:3:5) 클릭: 해당 위치로 이동'],
  ['Java 프로젝트: F5 / Shift+F5', '선택한 실행 구성으로 실행(Maven: 실행·테스트·컴파일·패키지·clean·직접 입력, 순수 자바·Eclipse: 실행·컴파일·직접 입력, 웹 프로젝트: 톰캣에서 실행) / 중지(Spring Boot 앱·톰캣까지 모두 종료) · 줄 번호 옆 ▶: 그 main·테스트만 실행 · 출력의 컴파일 오류·스택 줄 클릭: 해당 위치로 이동'],
  ['SSH 세션', '이름 줄의 + → "+ SSH 세션…": 저장한 서버나 ~/.ssh/config의 호스트에 접속(사용자 이름·비밀번호도 저장 가능) · 탭 오른쪽 클릭: 세션 닫기·세션 복제 · 탭을 화면 가장자리로 드래그: 화면 분할 · 다른 SSH 창의 탭 줄로 드래그: 그 창으로 옮기기 · [가−]/[가+](Ctrl+휠): 글자 크기(크기 숫자 클릭: 기본으로)'],
  ['SSH 동시 입력', '[≫ 동시 입력]: 나란히 보이는 SSH 창에 함께 입력 · [☐ 선택]: 선택한 창끼리만 함께 입력(다시 클릭하면 제외)'],
  ['S3 저장소', '줄 더블클릭: 폴더 열기·내용 보기 · 파일을 창에 끌어다 놓기: 업로드 · 줄을 탐색기나 바탕 화면으로 끌어다 놓기: 그 자리에 다운로드 · F5: 새로 고침 · Ctrl+L: 주소 편집'],
  ['DB 클라이언트', 'Ctrl+Enter: 커서가 있는 문장(선택한 부분) 실행 · F5·Ctrl+Shift+Enter: 전체 실행 · Alt+Shift+F: SQL 서식 지정 · 왼쪽 목록의 테이블 더블클릭: 조회 문장 넣기 · 자동 커밋은 꺼져 있음: 변경하면 창 색이 바뀌고 [커밋]·[롤백]으로 끝냄'],
  ['OpenSearch', 'Ctrl+Enter: Dev Tools에서 커서가 있는 요청(선택한 부분의 요청) 보내기 · Ctrl+Space: 자동 완성 · Alt+Shift+F: 본문 서식 지정 · F5: 현황 새로 고침'],
  ['접속 정보 내보내기·가져오기', '설정 → 접속 정보…(S3·SSH·DB·OpenSearch를 종류별로 보고 따로 옮김) · [내보내기…]: 암호화된 파일(또는 텍스트)과 암호화 토큰으로 · [가져오기…]: 그 파일(텍스트)과 토큰을 함께 입력'],
  ['출력 기록', 'SSH 창의 [● 출력 기록] 또는 셸 세션 오른쪽 클릭 → 출력을 파일로 기록…: 이후 출력을 파일에 기록 · 끄기: 오른쪽 클릭 → 출력 기록 끄기'],
  ['헥사', '0~F: 덮어쓰기 · Tab: 16진수 칸 ↔ 텍스트 칸 · Shift+방향키: 선택 · Ctrl+Z/Y: 되돌리기 · Ctrl+S: 저장(Ctrl+Shift+S: 다른 이름으로) · Ctrl+F, F3: 찾기 · Ctrl+G: 오프셋으로 이동 · Ctrl+C/V: 복사·붙여넣기 · 오른쪽 해석 항목 클릭: 해당 바이트로 이동'],
  ['로컬 LLM', 'Enter: 보내기 · Shift+Enter: 줄 바꿈 · Esc: 중지 · Shift+Tab: 묻기/편집 자동 허용/읽기 전용 · /: 명령 · @: 파일 · !: PowerShell 명령 · Ctrl+O: 생각과 결과 펼치기 · 허용 창에서 1·2·3'],
  ['난수·토큰', 'Enter·[생성]: 지금 설정으로 만들기 · 줄의 [복사]·[모두 복사]: 비밀번호와 토큰은 클립보드 기록에 남기지 않음 · 만든 값은 저장하지 않음'],
  ['타이머·알람', '사이드바 아래 [타이머]: 몇 분 뒤나 지정한 시각에 알림 (24시간 이내)'],
  ['헬스체크', '도구 → 헬스체크…: 등록한 주소를 1분마다 GET으로 확인, 실패하면 1분마다 알림'],
  ['워크스페이스 템플릿', '워크스페이스 구성을 저장해 두고 한 번에 적용 · 도구 → 워크스페이스 템플릿 · 이름 줄 오른쪽 클릭 → 템플릿으로 저장'],
  ['끌어다 놓기', '사이드바에 놓으면 항목으로 · 터미널에 놓으면 경로·텍스트 입력'],
  ['사이트(브라우저)', '[캡처]: 화면을 이미지 항목으로(Shift+클릭: 페이지 전체) · [Claude에게]: Claude 세션에 넘기기 · [외부 브라우저]: 기본 브라우저로 열기'],
  ['마인드맵', 'Tab: 하위 가지 · Enter: 형제 가지 · 글자 입력·F2: 편집(Shift+Enter: 줄 바꿈 · Esc: 취소) · Delete: 삭제 · 드래그: 옮기기 · Alt+↑/↓: 순서 바꾸기'],
  ['마인드맵', 'Ctrl+E: 맵 ↔ 코드 · 오른쪽 클릭: 마커·색 · Ctrl+/: 접기 · Ctrl+Z/Y: 되돌리기 · Ctrl+C/V: 가지 복사·붙여넣기 · 휠: 확대·축소 · 빈 곳 드래그: 맵 옮기기 · Shift+빈 곳 드래그·Ctrl+클릭: 여러 개 선택 · Ctrl+0: 맞춤 · Ctrl+S: 저장'],
  ['사이드바 빈 곳 클릭 뒤 ↑/↓', '항목 사이 이동 (Home/End: 처음·끝, Enter: 그 항목으로)'],
  ['설정 → 모양', '테마, 글꼴, 글자 크기'],
  ['Ctrl+Shift+B', '동시 입력 (나란히 보이는 모든 세션)'],
  ['Ctrl+V', '붙여넣기 (이미지 포함) · Ctrl+Shift+V: 이미지를 파일 경로로'],
  ['Ctrl+C', '선택 영역이 있으면 복사'],
  ['터미널에서 드래그', '선택하면(더블클릭·세 번 클릭 포함) 바로 클립보드에 복사(설정에서 끌 수 있음) · 오른쪽 클릭: 선택 영역이 있으면 복사, 없으면 붙여넣기 · Claude Code가 마우스 입력을 받을 때는 Shift+드래그로 선택'],
  ['Shift+Enter', '줄 바꿈'],
  ['링크 클릭', '웹 주소는 브라우저, 경로는 탐색기 · Ctrl+클릭: 파일 열기'],
  ['목록의 [보는 중]·[화면]', '[보는 중]: 입력이 가는 창의 항목 · [화면]: 나란히 보이는 다른 창의 항목'],
  ['목록에서 Ctrl+클릭', '화면에서 숨기기 (세션은 유지)'],
  ['목록에서 드래그', '다른 줄 위·아래: 순서 바꾸기 · 이름 줄 위: 그 워크스페이스로 옮기기 · 화면 가장자리: 화면 분할 · SSH 세션을 SSH 창의 탭 줄에: 그 창의 탭으로 · 이름 줄을 드래그: 워크스페이스 순서 바꾸기'],
  ['목록에서 더블클릭', '별칭 붙이기'],
  ['목록에서 오른쪽 클릭', '별칭·색·워크스페이스·폴더 열기·경로 복사 등 · 빈 곳: 새 워크스페이스'],
];

/**
 * 브라우저 엔진 정보: 지금 쓰는 엔진과 Chromium 버전을 보여 주고, 최신 안정판과 비교한다.
 * Cypher는 Chromium을 직접 싣지 않으므로(브라우저가 스스로 갱신한다) 갱신이 멈춰 있지 않은지만 살핀다.
 */
export async function showEngine() {
  const { invoke, make } = api;
  const row = (key, value) => {
    const line = make('div', 'row help');
    line.append(make('kbd', '', key), make('span', '', value));
    return line;
  };
  const info = await invoke('browser_engine_info');
  const chrome = info.engine === 'chrome';
  const major = (version) => Number(String(version).split('.')[0]) || 0;
  // 최신 버전은 인터넷에서 읽어야 하므로, 사용자가 단추를 눌렀을 때만 확인한다.
  const latest = row('최신 안정 버전', '아직 확인하지 않았습니다');
  const verdict = make('p', 'note', '');
  const check = make('button', 'row add', '최신 버전 확인');
  openPopup('브라우저 엔진 정보', [
    row('엔진', chrome ? 'chrome — 설치된 브라우저' : 'webview — 앱에 내장된 웹뷰'),
    row('브라우저', info.browser),
    row('Chromium 버전', info.version || '알 수 없음'),
    ...(info.path ? [row('실행 파일', info.path)] : []),
    latest, verdict, check,
    make('p', 'note', chrome
      ? '업데이트: 브라우저가 자동으로 업데이트합니다. 직접 하려면 chrome://settings/help(Edge는 edge://settings/help)에서 업데이트한 뒤 Cypher용 브라우저 창을 다시 엽니다.'
      : '업데이트: Windows가 Edge와 함께 자동으로 업데이트합니다. 직접 하려면 edge://settings/help에서 업데이트한 뒤 Cypher를 다시 시작합니다.'),
    make('p', 'note', '최신 버전 확인을 누를 때만 googlechromelabs.github.io에서 버전 번호를 읽습니다(보내는 정보 없음).'),
  ]);
  check.onclick = async () => {
    check.disabled = true;
    latest.lastChild.textContent = '확인 중…';
    try {
      const newest = await invoke('browser_latest_version');
      latest.lastChild.textContent = `${newest} (Chrome 안정 버전)`;
      const behind = major(newest) - major(info.version);
      verdict.textContent = !info.version ? ''
        : behind <= 0 ? '최신 버전입니다.'
        : behind === 1 ? '한 버전 이전입니다(새 버전이 배포되는 동안에는 정상).'
        : `최신 버전보다 ${behind}개 버전 이전입니다. 아래 방법으로 업데이트하세요.`;
      verdict.style.color = behind >= 2 ? 'var(--dead)' : '';
    } catch (err) {
      latest.lastChild.textContent = String(err);
    }
    check.disabled = false;
  };
}

/** Cypher의 저장소(소스·릴리즈·문의). */
const REPO = 'https://github.com/sukmin/cypher';

/** 웹 주소를 기본 브라우저로 연다. */
const openWeb = (url) => api.invoke('link_open', { target: url, cwd: '', openFile: false, line: null, col: null }).catch((err) => api.setStatus(String(err)));

/** 지금 버전과 GitHub 주소를 보여 주는 줄들(단축키 창의 맨 위와 정보 창에 쓴다). 주소는 누르면 기본 브라우저로 연다. */
async function aboutRows() {
  const { invoke, make } = api;
  const row = (key, value) => {
    const line = make('div', 'row help');
    line.append(make('kbd', '', key), value);
    return line;
  };
  const link = (url) => {
    const button = make('button', 'web-link', url);
    button.title = '기본 브라우저로 열기';
    button.onclick = () => openWeb(url);
    return button;
  };
  const version = await invoke('update_current').catch(() => '');
  return [
    row('버전', make('span', '', version ? `Cypher ${version}` : '알 수 없음')),
    row('GitHub', link(REPO)),
  ];
}

/** 라이선스 줄(정보 창). 글은 저장소의 LICENSE 파일에 있다. */
function licenseRow() {
  const { make } = api;
  const line = make('div', 'row help');
  const link = make('button', 'web-link', 'MIT 라이선스');
  link.title = '기본 브라우저로 열기';
  link.onclick = () => openWeb(`${REPO}/blob/master/LICENSE`);
  line.append(make('kbd', '', '라이선스'), link);
  return line;
}

export async function showHelp() {
  const { make } = api;
  openPopup('단축키', [
    ...await aboutRows(),
    make('hr', 'popup-rule'),
    ...HELP.map(([key, what]) => {
      const row = make('div', 'row help');
      row.append(make('kbd', '', key), make('span', '', what));
      return row;
    }),
  ]);
}

/** Cypher 정보: 지금 버전, GitHub 주소, 릴리즈 페이지. 인터넷에 나가지 않는다(주소를 눌렀을 때 기본 브라우저가 연다). */
export async function showAbout() {
  const { make } = api;
  const releases = make('button', 'row add', '릴리스 페이지 열기');
  releases.onclick = () => openWeb(`${REPO}/releases`);
  const update = make('button', 'row add', 'Cypher 업데이트…');
  update.onclick = () => showUpdate();
  openPopup('Cypher 정보', [
    ...await aboutRows(),
    licenseRow(),
    releases, update,
    make('p', 'note', 'Cypher는 MIT 라이선스로 공개되어 누구나 쓰고, 수정하고, 다시 배포할 수 있습니다.'),
  ]);
}

/**
 * Cypher 업데이트: [업데이트 확인]으로 GitHub의 최신 릴리즈를 읽고, 새 버전이면 [업데이트 및 재시작]으로
 * 내려받아 설치한 뒤 바로 새 버전으로 다시 시작한다(단추는 한 번에 하나만 보인다).
 * Cypher는 스스로 확인하러 나가지 않는다. 이 창의 단추를 눌렀을 때만 인터넷에 나간다(로그인·토큰은 필요 없다).
 */
/** 이번 실행에서 설치를 마친 버전. 설치는 됐는데 다시 시작하지 못했으면, 다시 누를 때 설치를 건너뛰고 다시 시작만 한다. */
let installedVersion = '';
/** 업데이트(설치와 다시 시작)가 돌고 있으면 그 약속. 업데이트 창을 닫아도 끝까지 가므로 창 밖에 둔다. */
let installing = null;
/** 설치가 마지막으로 알려 온 진행. 창을 다시 열었을 때 이어서 보여 준다. */
let lastProgress = null;
/** 진행을 그리는 함수(열려 있는 업데이트 창의 것). */
let progressSink = null;

/** 업데이트를 다운로드해 설치하는 중인지. */
export const updating = () => !!installing;

/** 최신 버전을 설치하고(이번 실행에서 이미 설치했으면 건너뛴다) 새 버전으로 다시 시작한다. 이미 돌고 있으면 그것을 돌려준다. */
function updateAndRestart() {
  if (installing) return installing;
  const { invoke, setStatus } = api;
  lastProgress = null;
  installing = (async () => {
    if (!installedVersion) installedVersion = await invoke('update_install');
    lastProgress = { stage: 'restart' };
    progressSink?.(lastProgress);
    await api.restartApp();
  })().finally(() => { installing = null; lastProgress = null; });
  // 창을 닫아 두었어도 실패는 상태 줄에 알린다.
  installing.catch((err) => setStatus(installedVersion
    ? `Cypher ${installedVersion}을(를) 설치했지만 다시 시작하지 못했습니다: ${err}`
    : `Cypher를 업데이트하지 못했습니다: ${err}`));
  return installing;
}

export async function showUpdate() {
  const { invoke, make, setStatus } = api;
  const row = (key, value) => {
    const line = make('div', 'row help');
    line.append(make('kbd', '', key), make('span', '', value));
    return line;
  };
  const megabytes = (bytes) => `${(bytes / (1 << 20)).toFixed(1)}MB`;
  const current = await invoke('update_current').catch(() => '');
  const latest = row('최신 버전', '아직 확인하지 않았습니다');
  const verdict = make('p', 'note', '');
  const notes = make('pre', 'note update-notes', '');
  notes.hidden = true;
  // 업데이트하는 동안: 진행 막대와 기다려 달라는 안내.
  const bar = make('progress', 'update-bar');
  bar.hidden = true;
  const wait = make('p', 'note update-wait', '끝나면 자동으로 다시 시작합니다. 그때까지 Cypher를 종료하지 마세요.');
  wait.hidden = true;
  // 단추는 한 번에 하나: 확인하기 전에는 [업데이트 확인], 새 버전을 찾으면 [업데이트 및 재시작].
  const check = make('button', 'row add', '업데이트 확인');
  const update = make('button', 'row add', '업데이트 및 다시 시작');
  update.hidden = true;
  // 여기서 설치할 수 없거나 실패했을 때만 보이는, 직접 내려받을 곳.
  const page = make('button', 'row add', '릴리스 페이지 열기');
  page.hidden = true;
  openPopup('Cypher 업데이트', [
    row('현재 버전', current || '알 수 없음'),
    latest, verdict, bar, wait, notes, check, update, page,
    make('p', 'note', '버튼을 누를 때만 GitHub에 접속합니다(보내는 정보 없음). '
      + '패키지는 체크섬(SHA-256)을 확인한 뒤 설치하며, 설정·메모·워크스페이스는 그대로 둡니다.'),
  ]);
  let found = null;
  /** 보일 단추를 정한다: 업데이트할 것이 있으면 [업데이트 및 재시작](이미 설치했으면 [재시작]), 아니면 [업데이트 확인]. */
  const offer = (ready) => {
    check.hidden = ready;
    update.hidden = !ready;
    update.textContent = installedVersion ? '다시 시작' : '업데이트 및 다시 시작';
  };
  check.onclick = async () => {
    check.disabled = true;
    latest.lastChild.textContent = '확인 중…';
    verdict.textContent = '';
    page.hidden = true;
    try {
      found = await invoke('update_check');
      latest.lastChild.textContent = `${found.latest}${found.published ? ` (${found.published})` : ''}`;
      if (!found.newer) {
        verdict.textContent = '최신 버전입니다.';
      } else {
        notes.textContent = found.notes.length > 4000 ? `${found.notes.slice(0, 4000)}\n…` : found.notes;
        notes.hidden = !found.notes;
        if (found.blocked) {
          verdict.textContent = `새 버전이 있습니다. ${found.blocked}`;
          page.hidden = !found.page;
        } else {
          verdict.textContent = `새 버전이 있습니다 (${megabytes(found.size)}).`;
          offer(true);
        }
      }
    } catch (err) {
      latest.lastChild.textContent = String(err);
    }
    check.disabled = false;
  };
  // 진행을 막대와 글로 보여 준다. 내려받기는 받은 양을 알 수 있고, 나머지 단계는 움직이는 막대로만 보여 준다.
  const showProgress = ({ stage, done, total }) => {
    if (stage === 'download' && total > 0) {
      bar.max = total;
      bar.value = done;
      verdict.textContent = `다운로드 중… ${megabytes(done)} / ${megabytes(total)} (${Math.floor((done * 100) / total)}%)`;
    } else {
      bar.removeAttribute('value');
      verdict.textContent = stage === 'check' ? '최신 릴리스를 확인하는 중…'
        : stage === 'unpack' ? '다운로드한 패키지를 확인하고 압축을 푸는 중…'
        : stage === 'restart' ? '새 버전으로 다시 시작하는 중…'
        : '실행 파일을 바꾸는 중…';
    }
  };
  progressSink = showProgress;
  /** 돌고 있는 업데이트를 이 창에서 따라간다(창을 닫았다 다시 열었을 때도 쓴다). */
  const follow = async (work) => {
    offer(true);
    update.disabled = true;
    bar.hidden = wait.hidden = false;
    page.hidden = true;
    bar.removeAttribute('value');
    verdict.textContent = '업데이트하는 중…';
    if (lastProgress) showProgress(lastProgress);
    try {
      await work; // 끝나면 새 창이 뜨고 이 창은 닫힌다.
    } catch (err) {
      verdict.textContent = installedVersion
        ? `${installedVersion}을(를) 설치했지만 다시 시작하지 못했습니다: ${err}`
        : `업데이트하지 못했습니다: ${err}`;
      bar.hidden = wait.hidden = true;
      update.disabled = false;
      // 설치는 됐으면 [재시작]만 남긴다. 아니면 같은 단추로 다시 해 볼 수 있고(창을 다시 열어 따라가던 중이었으면
      // [업데이트 확인]부터), 직접 받을 곳도 보여 준다.
      offer(!!installedVersion || !!found?.newer);
      page.hidden = !!installedVersion || !found?.page;
    }
  };
  update.onclick = () => {
    if (!installedVersion && !found?.newer) return;
    // 다시 시작하면 열린 세션이 끝난다: 누르기 전에 한 번 묻는다.
    const ask = (installedVersion
      ? `Cypher를 ${installedVersion}(으)로 다시 시작합니다.\n열린 세션은 종료됩니다.`
      : `Cypher를 ${found.latest}(으)로 업데이트한 뒤 다시 시작합니다.\n열린 세션은 종료됩니다.`) + api.workNote();
    if (!confirm(ask)) return;
    follow(updateAndRestart());
  };
  if (installing) follow(installing);
  else if (installedVersion) {
    // 설치만 되고 다시 시작하지 못한 채 창을 다시 열었다: 바로 [재시작]을 보여 준다.
    verdict.textContent = `${installedVersion}을(를) 설치했습니다. 다시 시작하면 적용됩니다.`;
    offer(true);
  }
  page.onclick = () => {
    if (found?.page) invoke('link_open', { target: found.page, cwd: '', openFile: false, line: null, col: null }).catch((err) => setStatus(String(err)));
  };
}

// ───────────────────────── 오른쪽 클릭 메뉴 ─────────────────────────

/**
 * items: { label, action } · { colors, action(color) } · { caption }(작은 설명 글)
 *      · { icons: [{ node(그림), title, on(켜진 것), action }] }(작은 그림 단추 한 줄)
 */
export function showMenu(ev, items) {
  const { make } = api;
  const menu = $('menu');
  menu.replaceChildren(...items.map((item) => {
    if (item.caption) return make('div', 'menu-caption', item.caption);
    if (item.icons) {
      const row = make('div', 'menu-icons');
      for (const icon of item.icons) {
        const button = make('button', icon.on ? 'on' : '');
        button.title = icon.title || '';
        button.append(icon.node);
        button.onclick = () => { hideMenu(); icon.action(); };
        row.append(button);
      }
      return row;
    }
    if (item.colors) {
      const row = make('div', 'swatches');
      for (const color of item.colors) {
        const swatch = make('button', 'swatch');
        swatch.style.background = color || 'transparent';
        swatch.title = color ? '이 색으로 표시' : '색 없음';
        if (!color) swatch.textContent = '×';
        swatch.onclick = () => { hideMenu(); item.action(color); };
        row.append(swatch);
      }
      return row;
    }
    const button = make('button', '', item.label);
    button.onclick = () => { hideMenu(); item.action(); };
    // 지금은 할 수 없는 일은 흐리게 보이고 누를 수 없다(무엇을 할 수 있는지는 보이게 둔다).
    if (item.disabled) button.disabled = true;
    return button;
  }));
  menu.hidden = false;
  const { width, height } = menu.getBoundingClientRect();
  menu.style.left = `${Math.min(ev.clientX, innerWidth - width - 4)}px`;
  menu.style.top = `${Math.max(4, Math.min(ev.clientY, innerHeight - height - 4))}px`;
}

function hideMenu() {
  $('menu').hidden = true;
}

// ───────────────────────── 변경 내용 옆 창 ─────────────────────────
// 세션 폴더의 바뀐 파일과 차이를 보여 준다. 차이의 줄을 골라 한마디를 달아 세션 입력창에 넣고,
// 파일의 변경을 되돌리고, 고른 파일만 커밋할 수 있다.

const MAX_DIFF_LINES = 6000;   // 한 파일에서 보여 주는 차이 줄 수
const MAX_QUOTE_LINES = 40;    // 세션에 넣는 글에 싣는 줄 수

let diffSession = null;
let diffRoot = '';
let diffBranch = '';
let diffFiles = [];            // 바뀐 파일 목록 { status, path, untracked, from }
let diffSelected = '';
let diffLines = [];            // 지금 보이는 차이의 줄들(parseDiff가 만든 것)
let diffShown = null;          // 지금 그려 둔 차이 { root, path, text }. 같은 내용이면 다시 그리지 않는다.
let picked = new Set();        // 고른 줄(diffLines에서의 순번)
let pickAnchor = null;         // Shift+클릭으로 범위를 고를 때의 기준 줄
let pickDrag = null;           // 끌어서 고르는 중 { from, base, moved }
let commitDraft = { root: '', text: '' }; // 쓰다 만 커밋 메시지(창을 닫았다 열어도 남는다)

export const diffOpen = () => !$('diff').hidden;

// ── 차이 읽기(화면 없이 도는 계산) ──

/**
 * git이 내놓은 차이 글을 줄 목록으로 바꾼다. 줄마다 종류와 실제 파일에서의 줄 번호를 붙인다.
 *   kind: 'meta'(파일 머리) | 'hunk'(갈래 머리 @@) | 'add' | 'del' | 'ctx'(그대로인 줄) | 'note'(\ No newline …)
 *   oldNo / newNo: 옛 파일·새 파일에서의 줄 번호. 추가된 줄은 newNo만, 지운 줄은 oldNo만 있다(없는 쪽은 null).
 * 갈래 머리(`@@ -a,b +c,d @@`)의 줄 수만큼만 내용으로 읽으므로, `--- `로 시작하는 지운 줄도 파일 머리와 헷갈리지 않는다.
 */
export function parseDiff(text) {
  const raw = String(text).split('\n');
  if (raw.length && raw[raw.length - 1] === '') raw.pop();
  const lines = [];
  let oldNo = 0, newNo = 0;       // 다음에 올 줄의 번호
  let oldLeft = 0, newLeft = 0;   // 이 갈래에 남은 줄 수
  let loose = false;              // 줄 수를 알 수 없는 갈래(충돌 난 파일의 합친 차이 등): 앞 글자로만 가른다.
  for (const each of raw) {
    const line = each.endsWith('\r') ? each.slice(0, -1) : each;
    const push = (kind, o = null, n = null) => lines.push({ kind, text: line, oldNo: o, newNo: n });
    const mark = line[0];
    if (line.startsWith('@@')) {
      const head = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(line);
      loose = !head;
      oldLeft = newLeft = 0;
      if (head) {
        oldNo = Number(head[1]);
        newNo = Number(head[3]);
        oldLeft = head[2] == null ? 1 : Number(head[2]);
        newLeft = head[4] == null ? 1 : Number(head[4]);
      }
      push('hunk');
    } else if (mark === '\\') {
      push('note');
    } else if (loose && (mark === '+' || mark === '-' || mark === ' ')) {
      push(mark === '+' ? 'add' : mark === '-' ? 'del' : 'ctx');
    } else if (mark === ' ' && oldLeft > 0 && newLeft > 0) {
      push('ctx', oldNo++, newNo++);
      oldLeft--; newLeft--;
    } else if (mark === '+' && newLeft > 0) {
      push('add', null, newNo++);
      newLeft--;
    } else if (mark === '-' && oldLeft > 0) {
      push('del', oldNo++, null);
      oldLeft--;
    } else if (line === '' && oldLeft > 0 && newLeft > 0) {
      // 갈래 안의 빈 줄: 앞의 공백 없이 적힌 그대로인 빈 줄이다(git의 diff.suppressBlankEmpty 설정).
      push('ctx', oldNo++, newNo++);
      oldLeft--; newLeft--;
    } else {
      // 갈래 밖의 줄: 파일 머리(diff, index, ---, +++ …)나 덧붙은 안내 글.
      loose = false;
      oldLeft = newLeft = 0;
      push('meta');
    }
  }
  return lines;
}

/**
 * 줄마다 화면에서의 순번(`index`)을 붙인다. 순번이 이어지면 붙어 있는 줄이다.
 * 안내 줄(\ No newline at end of file)은 세지 않는다: 그 줄을 사이에 둔 지운 줄과 추가된 줄은 붙어 있는 것으로 본다.
 */
export function numberLines(lines) {
  let index = -1;
  return lines.map((line) => ({ index: line.kind === 'note' ? index : ++index, ...line }));
}

/** 줄 번호를 말로: "42줄", "42~45줄". */
const lineSpan = (numbers) => (numbers[0] === numbers[numbers.length - 1]
  ? `${numbers[0]}줄` : `${numbers[0]}~${numbers[numbers.length - 1]}줄`);

/**
 * 고른 줄들(순번 `index`가 붙은 줄, 순서대로)을 화면에서 붙어 있는 것끼리 구간으로 묶는다.
 * 구간마다 가리키는 말(label)을 붙인다: 새 파일 기준 "42~45줄", 지운 줄뿐이면 "(지워진 줄, 옛 42~45줄)".
 */
export function segmentsOf(lines) {
  const segments = [];
  for (const line of lines) {
    const last = segments[segments.length - 1];
    if (last && last.lines[last.lines.length - 1].index + 1 === line.index) last.lines.push(line);
    else segments.push({ lines: [line], label: '' });
  }
  for (const segment of segments) {
    const fresh = segment.lines.map((line) => line.newNo).filter((n) => n != null);
    const old = segment.lines.map((line) => line.oldNo).filter((n) => n != null);
    segment.label = fresh.length ? lineSpan(fresh) : old.length ? `(삭제된 줄, 원래 ${lineSpan(old)})` : '';
  }
  return segments;
}

/**
 * 고른 줄과 사용자가 적은 한마디를 세션 입력창에 넣을 글로 만든다.
 * 구간마다 "`경로` 42~45줄:" 머리와 차이 그대로의 코드 블록을 두고, 맨 끝에 한마디를 붙인다.
 * 줄이 많으면 앞의 40줄만 싣는다.
 */
export function quoteLines(path, lines, comment = '') {
  // 줄 안에 ```가 있어도 코드 블록이 끊기지 않게, 가장 긴 것보다 하나 긴 울타리를 쓴다.
  const longest = Math.max(0, ...lines.map((line) => Math.max(0, ...(line.text.match(/`+/g) || []).map((run) => run.length))));
  const fence = '`'.repeat(Math.max(3, longest + 1));
  const parts = [];
  let left = MAX_QUOTE_LINES;
  for (const segment of segmentsOf(lines)) {
    if (left <= 0) break;
    const shown = segment.lines.slice(0, left);
    left -= shown.length;
    parts.push(`\`${path}\`${segment.label ? ` ${segment.label}` : ''}:\n${fence}diff\n${shown.map((line) => line.text).join('\n')}\n${fence}`);
  }
  if (lines.length > MAX_QUOTE_LINES) parts.push(`… (이하 ${lines.length - MAX_QUOTE_LINES}줄 생략)`);
  return `${parts.join('\n')}\n${String(comment).trim()}`;
}

// ── 옆 창 ──

/** 옆 창에 단추와 "고른 줄에 한마디 달기" 줄을 끼워 넣고, 줄 고르기를 건다(시작할 때 한 번). */
function initDiff() {
  const { make } = api;
  const $view = $('diff-view');

  const commit = make('button', '', '커밋…');
  Object.assign(commit, { id: 'diff-commit', disabled: true, onclick: showCommit });
  commit.title = '선택한 파일만 커밋 (푸시 안 함)';
  $('diff-refresh').before(commit);

  const bar = make('div');
  Object.assign(bar, { id: 'diff-quote', hidden: true });
  const where = make('span', 'where');
  where.id = 'diff-quote-where';
  const text = make('textarea');
  Object.assign(text, {
    id: 'diff-quote-text', rows: 1, spellcheck: false, autocomplete: 'off',
    placeholder: '이 부분을 어떻게 할지 입력하세요 (Enter: 세션에 넣기)',
  });
  const send = make('button', 'send', '세션에 넣기');
  send.id = 'diff-quote-send';
  send.title = '보내지 않고 입력창에만 넣기 (Enter)';
  send.onclick = sendQuote;
  const clear = make('button', '', '선택 해제');
  clear.title = '줄 선택 해제 (Esc)';
  clear.onclick = () => clearPicked();
  bar.append(where, text, send, clear);
  $view.after(bar);

  const grow = () => { text.style.height = 'auto'; text.style.height = `${Math.min(120, text.scrollHeight + 2)}px`; };
  text.addEventListener('input', grow);
  text.addEventListener('keydown', (ev) => {
    if (ev.isComposing || ev.keyCode === 229) return; // 한글을 조합하는 중의 Enter는 글자 확정이다.
    if (ev.key === 'Enter' && !ev.shiftKey && !ev.ctrlKey && !ev.altKey) { ev.preventDefault(); sendQuote(); }
    else if (ev.key === 'Escape') { ev.preventDefault(); clearPicked(); }
  });

  // 줄 고르기: Windows의 여러 개 고르기와 같다.
  //   누르기: 그 줄만 고른다(다른 줄은 풀린다) · Ctrl+누르기: 그 줄을 넣거나 뺀다 · Shift+누르기: 기준 줄부터 그 줄까지만 고른다
  //   Ctrl+Shift+누르기: 그 범위를 고른 것에 더한다 · 끌기: 지나간 줄만 고른다(Ctrl을 누른 채 끌면 고른 것에 더한다)
  //   고를 수 없는 곳(파일·구간 머리, 빈 곳)을 누르면 모두 풀린다.
  // 한 줄 안에서 글자를 긁는 것은 글자 선택으로 둔다(복사할 수 있게).
  $view.tabIndex = -1;
  $view.addEventListener('mousedown', (ev) => {
    if (ev.button !== 0) return;
    const index = lineAt(ev.target);
    if (index == null || !pickable(index)) {
      // 스크롤 막대를 누른 것은 빈 곳을 누른 것이 아니다(고른 줄을 둔 채 스크롤할 수 있게).
      const box = $view.getBoundingClientRect();
      const onBar = ev.target === $view
        && (ev.clientX - box.left - $view.clientLeft >= $view.clientWidth || ev.clientY - box.top - $view.clientTop >= $view.clientHeight);
      if (!onBar && !ev.ctrlKey && !ev.shiftKey && picked.size) clearPicked(false);
      return;
    }
    if (ev.shiftKey) {
      ev.preventDefault(); // 글자 선택이 번지지 않게 한다.
      if (pickAnchor == null || !pickable(pickAnchor)) pickAnchor = index;
      setPicked(withRange(ev.ctrlKey ? picked : new Set(), pickAnchor, index));
      return;
    }
    // Ctrl을 누른 채면 이미 고른 줄을 그대로 두고 더한다. 아니면 새로 고른다.
    pickDrag = { from: index, add: ev.ctrlKey, base: ev.ctrlKey ? new Set(picked) : new Set(), moved: false };
  });
  document.addEventListener('mousemove', (ev) => {
    if (!pickDrag) return;
    if (!(ev.buttons & 1)) { // 창 밖에서 단추를 놓았다: 끌기만 그만둔다.
      pickDrag = null;
      $view.classList.remove('picking');
      return;
    }
    const index = lineAt(document.elementFromPoint(ev.clientX, ev.clientY));
    if (index == null || (!pickDrag.moved && index === pickDrag.from)) return;
    if (!pickDrag.moved) {
      pickDrag.moved = true;
      $view.classList.add('picking');
    }
    getSelection()?.removeAllRanges();
    setPicked(withRange(pickDrag.base, pickDrag.from, index));
  });
  document.addEventListener('mouseup', () => endPickDrag());
  $view.addEventListener('keydown', (ev) => {
    if (ev.key === 'Escape' && picked.size) { ev.preventDefault(); clearPicked(); }
    // 고른 줄이 있고 긁어 고른 글자가 없으면 Ctrl+C는 고른 줄을 복사한다(앞의 +/- 표시는 뺀다).
    else if (ev.ctrlKey && !ev.shiftKey && ev.key.toLowerCase() === 'c' && picked.size && getSelection()?.isCollapsed) {
      ev.preventDefault();
      const copied = pickedLines().map((line) => line.text.slice(1)).join('\n');
      api.invoke('clipboard_write', { text: copied })
        .then(() => api.setStatus(`선택한 ${picked.size}줄을 복사했습니다.`))
        .catch((err) => api.setStatus(String(err)));
    }
  });
}

/** 옆 창을 열거나 닫는다. 열면 활성 세션 폴더의 변경 내용을 보여 준다. */
export function toggleDiff(open = !diffOpen()) {
  $('diff').hidden = !open;
  $('changes').classList.toggle('on', open);
  if (open) showDiff(api.getActive());
  else api.focusActive();
}

/** 옆 창이 열려 있으면 이 세션의 변경 내용으로 바꾼다. */
export function showDiff(s) {
  if (!diffOpen() || !s) return;
  if (diffSession !== s) diffSelected = '';
  diffSession = s;
  loadDiff();
}

/** 이 세션의 작업이 끝났을 때 옆 창을 새로 읽는다. */
export function diffRefreshFor(s) {
  if (!diffOpen() || s !== diffSession) return;
  // 고른 줄에 한마디를 적는 중이면 미룬다: 다시 읽어 차이가 달라졌으면 줄 선택이 풀리면서 적던 칸이 숨고 초점도 옮겨져,
  // 치던 글자가 끊긴다(응답이 끝날 때마다 다시 읽는다). 한마디를 넣거나 선택을 풀 때 다시 읽는다(setPicked).
  const $text = $('diff-quote-text');
  if ($text && !$('diff-quote').hidden && (document.activeElement === $text || $text.value.trim())) { refreshHeld = true; return; }
  loadDiff();
}
/** 한마디를 적는 동안 미뤄 둔 다시 읽기가 있는지. */
let refreshHeld = false;

async function loadDiff() {
  const { invoke, make } = api;
  const s = diffSession;
  if (!s) return;
  const $files = $('diff-files'), $view = $('diff-view');
  try {
    const changes = await invoke('git_changes', { cwd: s.cwd });
    if (s !== diffSession) return; // 읽는 사이 다른 세션으로 바뀌었다.
    diffRoot = changes.root;
    diffBranch = changes.branch;
    diffFiles = changes.files;
    $('diff-commit').disabled = !changes.files.length;
    $('diff-title').textContent =
      `변경 내용 — ${api.label(s)}${changes.branch ? ` (${changes.branch})` : ''} · ${changes.files.length}개`;
    $files.replaceChildren(...changes.files.map((file) => {
      const row = make('li', file.path === diffSelected ? 'selected' : '');
      row.append(make('span', `status ${file.untracked ? 'new' : ''}`, file.status), make('span', 'path', file.path));
      row.title = `${file.from ? `${file.from} → ` : ''}${file.path} (더블클릭: 열기)`;
      row.dataset.path = file.path;
      row.onclick = () => selectFile(file);
      row.ondblclick = () => openChanged(diffRoot, file.path, true);
      row.oncontextmenu = (ev) => { ev.preventDefault(); ev.stopPropagation(); fileMenu(file, ev); };
      return row;
    }));
    const current = changes.files.find((f) => f.path === diffSelected) || changes.files[0];
    if (current) selectFile(current);
    else showNoDiff('바뀐 파일이 없습니다.');
  } catch (err) {
    $('diff-title').textContent = '변경 내용';
    diffFiles = [];
    $('diff-commit').disabled = true;
    $files.replaceChildren();
    showNoDiff(String(err));
  }
}

/** 바뀐 파일을 연다(`openFile`이 거짓이면 탐색기에서 보여 주기만 한다). */
function openChanged(root, path, openFile) {
  api.invoke('link_open', { target: `${root}/${path}`, cwd: root, openFile, line: null, col: null })
    .catch((err) => api.setStatus(String(err)));
}

async function selectFile(file) {
  const { invoke } = api;
  diffSelected = file.path;
  for (const row of $('diff-files').children) row.classList.toggle('selected', row.dataset.path === file.path);
  const root = diffRoot;
  try {
    // 이름을 바꾼 파일은 원래 경로도 넘긴다(복사한 파일은 원래 파일이 그대로 있으니 넘기지 않는다).
    const from = file.from && file.status === '이름 변경' ? file.from : null;
    const text = await invoke('git_diff', { root, path: file.path, untracked: file.untracked, from });
    if (diffSelected !== file.path || diffRoot !== root) return;
    // 달라진 것이 없으면 그대로 둔다(작업이 끝나 새로 읽어도 고른 줄과 보던 자리가 남는다).
    if (diffShown && diffShown.root === root && diffShown.path === file.path && diffShown.text === text) return;
    renderDiff(root, file.path, text);
  } catch (err) {
    if (diffSelected === file.path) showNoDiff(String(err));
  }
}

/** 차이 대신 안내 글을 보여 준다. 고른 줄은 풀린다(적어 둔 한마디는 남는다). */
function showNoDiff(message) {
  diffLines = [];
  diffShown = null;
  clearPicked(false);
  $('diff-view').replaceChildren(api.make('p', 'note', message));
}

/** 차이를 그린다. 줄마다 왼쪽에 옛 파일·새 파일의 줄 번호를 흐리게 보여 준다. */
function renderDiff(root, path, text) {
  const { make } = api;
  const $view = $('diff-view');
  const all = parseDiff(text);
  diffLines = all.slice(0, MAX_DIFF_LINES);
  diffShown = { root, path, text };
  clearPicked(false);
  if (!text.trim()) {
    $view.replaceChildren(make('p', 'note', '차이가 없습니다(이진 파일이거나 권한만 바뀜).'));
    return;
  }
  let widest = 1;
  for (const line of diffLines) widest = Math.max(widest, line.oldNo || 0, line.newNo || 0);
  const width = String(widest).length;
  const number = (n) => String(n ?? '').padStart(width);
  const rows = diffLines.map((line, index) => {
    const row = make('div', line.kind === 'ctx' ? '' : line.kind === 'note' ? 'meta' : line.kind);
    row.dataset.i = index;
    row.append(make('span', 'no', `${number(line.oldNo)} ${number(line.newNo)} `), make('span', 'code', line.text || ' '));
    return row;
  });
  if (all.length > MAX_DIFF_LINES) rows.push(make('div', 'meta', `… (${MAX_DIFF_LINES}줄까지만 표시)`));
  $view.replaceChildren(...rows);
  $view.scrollTop = 0;
}

// ── 줄 고르기와 세션에 넣기 ──

/** 그 요소가 속한 차이 줄의 순번. 차이 줄이 아니면 null. */
function lineAt(target) {
  const row = target?.closest?.('#diff-view > div[data-i]');
  return row ? Number(row.dataset.i) : null;
}

/** 고를 수 있는 줄인지: 추가·삭제·그대로인 줄만(갈래 머리와 파일 머리는 고르지 않는다). */
const pickable = (index) => ['add', 'del', 'ctx'].includes(diffLines[index]?.kind);

/** base에 a~b 사이의 고를 수 있는 줄을 더한 것. */
function withRange(base, a, b) {
  const next = new Set(base);
  for (let index = Math.min(a, b); index <= Math.max(a, b); index++) if (pickable(index)) next.add(index);
  return next;
}

/** 고른 줄들을 순서대로(붙어 있는지 알 수 있게 순번 `index`를 붙여서). */
function pickedLines() {
  const numbered = numberLines(diffLines);
  return [...picked].sort((a, b) => a - b).map((at) => numbered[at]).filter(Boolean);
}

function setPicked(next) {
  picked = next;
  for (const row of $('diff-view').children) {
    if (row.dataset.i != null) row.classList.toggle('picked', picked.has(Number(row.dataset.i)));
  }
  const lines = pickedLines();
  const $bar = $('diff-quote');
  if (!$bar) return;
  const typing = document.activeElement === $('diff-quote-text');
  $bar.hidden = !lines.length;
  if (!lines.length) {
    if (typing) $('diff-view').focus(); // 입력칸이 사라졌으니 초점을 차이 화면에 둔다.
    // 한마디를 적는 동안 미뤄 둔 다시 읽기를 한다.
    if (refreshHeld) { refreshHeld = false; setTimeout(() => { if (diffOpen()) loadDiff(); }, 0); }
    return;
  }
  const segments = segmentsOf(lines);
  const range = `${segments[0].label}${segments.length > 1 ? ` 외 ${segments.length - 1}곳` : ''}`;
  $('diff-quote-where').textContent = `${diffSelected}${range ? ` ${range}` : ''} · ${lines.length}줄 선택`;
  $('diff-quote-where').title = segments.map((segment) => segment.label).filter(Boolean).join(', ');
}

/** 고른 줄을 모두 푼다. 적어 둔 한마디는 지우지 않는다. */
function clearPicked(refocus = true) {
  pickAnchor = null;
  pickDrag = null;
  $('diff-view').classList.remove('picking');
  const had = picked.size > 0;
  setPicked(new Set());
  if (refocus && had) $('diff-view').focus();
}

/**
 * 끌기를 마친다. 움직이지 않았으면 그냥 누른 것이다: 그 줄만 고른다(다른 줄은 풀린다).
 * Ctrl을 누른 채 눌렀으면 다른 줄은 그대로 두고 그 줄을 넣거나 뺀다.
 */
function endPickDrag() {
  if (!pickDrag) return;
  const { from, add, moved } = pickDrag;
  pickDrag = null;
  $('diff-view').classList.remove('picking');
  pickAnchor = from;
  if (moved) return;
  if (!getSelection()?.isCollapsed) return; // 한 줄 안에서 글자를 긁어 골랐다.
  if (!add) return setPicked(new Set([from]));
  const next = new Set(picked);
  if (next.has(from)) next.delete(from); else next.add(from);
  setPicked(next);
}

/**
 * 고른 줄을 넣을 수 있는 세션들 { s, label }.
 * 변경 내용을 보고 있는 항목이 돌고 있는 Claude 세션이면 그 세션, 아니면 같은 묶음의 Claude 세션들.
 * (PowerShell 같은 셸에는 넣지 않는다. 여러 줄을 붙여넣으면 줄마다 명령으로 실행된다.)
 */
function quoteTargets() {
  const s = diffSession;
  if (!s) return [];
  if (s.term && !s.exited && (api.runsClaude ? api.runsClaude(s) : s.profile?.claude) && s.pane?.isConnected !== false) return [{ s, label: api.label(s) }];
  return api.claudes?.(s) || [];
}

/** [세션에 넣기]: 고른 줄과 한마디를 세션 입력창에 넣는다(보내지는 않는다). 넣을 세션이 여럿이면 고르게 한다. */
function sendQuote() {
  const lines = pickedLines();
  if (!lines.length) return;
  const $text = $('diff-quote-text');
  const targets = quoteTargets();
  if (!targets.length) {
    return api.setStatus('넣을 Claude 세션이 없습니다. 이 워크스페이스에 Claude 세션을 연 뒤 다시 누르세요.');
  }
  const give = (target) => {
    const now = pickedLines(); // 고르는 사이 차이가 새로 그려졌을 수 있다.
    if (!now.length) return api.setStatus('변경 내용이 바뀌어 줄 선택이 해제되었습니다. 다시 선택해 주세요.');
    const text = quoteLines(diffSelected, now, $text.value);
    $text.value = '';
    $text.style.height = 'auto';
    clearPicked(false);
    if (api.pasteTo) api.pasteTo(target.s, text); else api.pasteText(text);
    api.setStatus(`"${target.label}" 입력창에 넣었습니다. 확인한 뒤 Enter로 보내세요.`);
  };
  if (targets.length === 1) return give(targets[0]);
  const rect = $('diff-quote-send').getBoundingClientRect();
  showMenu({ clientX: rect.left, clientY: rect.top }, [
    { caption: '어느 Claude 세션에 넣을까요?' },
    ...targets.map((target) => ({ label: target.label, action: () => give(target) })),
  ]);
}

// ── 파일 되돌리기 ──

/** 파일 목록의 줄을 오른쪽 클릭했을 때의 메뉴. */
function fileMenu(file, ev) {
  const root = diffRoot;
  if (diffSelected !== file.path) selectFile(file);
  showMenu(ev, [
    { caption: file.from ? `${file.from} → ${file.path}` : file.path },
    file.untracked
      ? { caption: '새 파일이라 되돌릴 원본이 없습니다' }
      : { label: '이 파일의 변경 되돌리기…', action: () => revertFile(root, file) },
    { label: '파일 열기', action: () => openChanged(root, file.path, true) },
    { label: '탐색기에서 보기', action: () => openChanged(root, file.path, false) },
    {
      label: '경로 복사',
      action: () => {
        const full = `${root}/${file.path}`.replace(/\//g, '\\');
        api.invoke('clipboard_write', { text: full })
          .then(() => api.setStatus(`복사했습니다: ${full}`))
          .catch((err) => api.setStatus(String(err)));
      },
    },
  ]);
}

/** 파일 하나의 변경을 마지막 커밋의 내용으로 되돌린다. 되돌리기 전의 차이는 앱이 파일로 보관한다. */
async function revertFile(root, file) {
  const { invoke, setStatus } = api;
  const what = file.status === '삭제' ? '삭제한 파일을 복원합니다' : '마지막 커밋의 내용으로 돌아갑니다';
  if (!confirm(`"${file.path}"의 변경을 되돌릴까요?\n${what}. 되돌리기 전의 변경 내용은 파일로 보관해 둡니다.`)) return;
  try {
    const saved = await invoke('git_revert', { root, path: file.path, from: file.from || null, untracked: !!file.untracked });
    setStatus(`되돌렸습니다: ${file.path} (백업: ${saved})`);
  } catch (err) {
    setStatus(`되돌리지 못했습니다: ${err}`);
  }
  loadDiff();
}

// ── 커밋 ──

/** [커밋…]: 바뀐 파일 가운데 고른 것만, 적은 메시지로 커밋한다. 푸시는 하지 않는다. */
function showCommit() {
  const { invoke, make, setStatus } = api;
  const root = diffRoot, files = diffFiles.slice();
  if (!files.length) return;
  let busy = false;

  const checks = files.map((file) => {
    const box = make('input');
    Object.assign(box, { type: 'checkbox', checked: true });
    const row = make('label', 'commit-file');
    row.append(box, make('span', `status ${file.untracked ? 'new' : ''}`, file.status),
      make('span', 'path', file.from ? `${file.from} → ${file.path}` : file.path));
    row.title = file.path;
    return { file, box, row };
  });
  const all = make('input');
  Object.assign(all, { type: 'checkbox', checked: true });
  const count = make('span', 'row-note', '');
  const head = make('label', 'commit-file commit-all');
  head.append(all, make('span', 'path', '모두 선택'), count);
  const list = make('div', 'commit-files');
  list.append(...checks.map((check) => check.row));
  const message = make('textarea', 'commit-message');
  Object.assign(message, {
    rows: 4, spellcheck: false, autocomplete: 'off',
    placeholder: '커밋 메시지 (Ctrl+Enter: 커밋)',
    value: commitDraft.root === root ? commitDraft.text : '',
  });
  const problem = make('p', 'note commit-error', '');
  const run = make('button', 'row add', '커밋');

  const chosen = () => checks.filter((check) => check.box.checked).map((check) => check.file.path);
  const sync = () => {
    const n = chosen().length;
    all.checked = n === files.length;
    all.indeterminate = n > 0 && n < files.length;
    count.textContent = `${n}/${files.length}개 선택`;
    run.disabled = busy || !n || !message.value.trim();
    run.textContent = busy ? '커밋하는 중…' : `커밋 (파일 ${n}개)`;
    run.title = !n ? '커밋할 파일을 선택하세요' : !message.value.trim() ? '커밋 메시지를 입력하세요' : 'Ctrl+Enter';
  };
  // 이 커밋 창이 지금 화면에 떠 있는지. 창을 닫아도 내용은 그대로 붙어 있으므로(다른 창을 띄울 때 바뀐다) 열려 있는지도 본다.
  const showing = () => message.isConnected && $('popup').open;
  const commit = async () => {
    if (run.disabled) return;
    busy = true;
    problem.textContent = '';
    sync();
    try {
      const made = await invoke('git_commit', { root, paths: chosen(), message: message.value.trim() });
      commitDraft = { root: '', text: '' };
      if (showing()) close();
      setStatus(`커밋했습니다: ${made}`);
    } catch (err) {
      busy = false;
      problem.textContent = `커밋하지 못했습니다:\n${err}`;
      sync();
      if (!showing()) setStatus(`커밋하지 못했습니다: ${err}`); // 기다리는 사이 창을 닫았다.
    }
    loadDiff(); // 실패했더라도 색인에 올리는 데까지는 됐을 수 있으니 목록을 맞춘다.
  };

  all.onchange = () => { for (const check of checks) check.box.checked = all.checked; sync(); };
  for (const check of checks) check.box.onchange = sync;
  message.addEventListener('input', () => { commitDraft = { root, text: message.value }; sync(); });
  message.addEventListener('keydown', (ev) => {
    if (ev.ctrlKey && ev.key === 'Enter' && !ev.isComposing) { ev.preventDefault(); commit(); }
  });
  run.onclick = commit;
  sync();

  const close = openPopup('커밋', [
    make('p', 'note', `${diffBranch ? `${diffBranch} 브랜치` : '현재 브랜치'}에 커밋합니다(푸시는 하지 않음).`),
    head, list, message, problem, run,
  ]);
  message.focus();
}
