// 접속 정보 내보내기·가져오기: S3 접속 정보와 SSH 서버를 다른 PC로 옮긴다(앱의 conn_io.rs).
//
// 내보내기는 두 가지를 준다: 암호화된 접속 정보 파일과, 그 파일을 여는 암호화 토큰(32글자). 토큰은 어디에도 저장하지 않고
// 내보내기를 마친 창에서 한 번만 보인다. 가져오기는 그 파일과 토큰을 함께 받아야 한다(파일만, 토큰만으로는 열리지 않는다).
// 둘을 서로 다른 길로 전달하면 옮기는 동안 키와 비밀번호가 지켜진다.
// - 잠금 비밀번호로 잠근 S3 접속 정보는 여기서 그 비밀번호를 받아야 키를 넣는다(비워 두면 키 없이 내보낸다).
// - 가져오기는 파일을 열어 무엇이 들어올지 먼저 보여 주고, [가져오기]를 누르면 저장한다. 같은 것(S3는 이름과 주소,
//   SSH는 주소·포트·사용자 이름)이 있으면 덮어쓰고, 없으면 추가한다. 키와 비밀번호는 이 PC의 Windows 계정으로 다시 암호화한다.
// - 키와 비밀번호는 화면으로 오지 않는다(파일을 읽고 쓰는 것은 앱이 한다). 화면에 오는 비밀은 내보낸 토큰뿐이다.

let api = null; // { invoke, make, openPopup, setStatus }
const listeners = new Set();

export function initConns(given) {
  api = given;
}

/** 가져오기를 마치면 부를 함수를 단다(접속 정보 목록을 다시 읽게). 떼는 함수를 돌려준다. */
export function onConnsImported(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

const count = (n) => Number(n || 0).toLocaleString('ko-KR');

/** 창이 닫힐 때 한 번 부른다(이 창의 내용이 아직 보이고 있으면 다음 닫힘을 기다린다: 닫힘 알림은 늦게 올 수 있다). */
function whenClosed(node, fn) {
  const dialog = document.getElementById('popup');
  const onClose = () => {
    if (dialog.open && node.isConnected) { dialog.addEventListener('close', onClose, { once: true }); return; }
    fn();
  };
  dialog.addEventListener('close', onClose, { once: true });
}

/** 접속 정보 내보내기 창. */
export async function exportConnections() {
  const { invoke, make, openPopup, setStatus } = api;
  let s3 = [], ssh = [];
  try {
    [s3, ssh] = await Promise.all([invoke('s3_conns'), invoke('ssh_saved').then((listed) => listed.hosts || [])]);
  } catch (err) {
    setStatus(String(err));
    return;
  }
  if (!s3.length && !ssh.length) { setStatus('내보낼 접속 정보가 없습니다.'); return; }
  const check = (label, on, disabled) => {
    const row = make('label', 's3-check');
    const input = make('input');
    Object.assign(input, { type: 'checkbox', checked: on, disabled });
    row.append(input, make('span', '', label));
    return { row, input };
  };
  const withPassword = ssh.filter((host) => host.has_password).length;
  const pickS3 = check(`S3 접속 정보 ${count(s3.length)}개`, s3.length > 0, !s3.length);
  const pickSsh = check(`SSH 서버 ${count(ssh.length)}개${withPassword ? ` (비밀번호 ${count(withPassword)}개)` : ''}`, ssh.length > 0, !ssh.length);
  const picks = make('div', 'ssh-form');
  picks.append(pickS3.row, pickSsh.row);

  // 잠금 비밀번호로 잠근 S3 접속 정보: 비밀번호를 받아야 키를 풀어 넣는다.
  const locked = s3.filter((conn) => conn.locked && conn.has_keys !== false);
  const unlockFields = locked.map((conn) => {
    const row = make('label', 'ssh-field');
    const input = make('input');
    Object.assign(input, { type: 'password', placeholder: '잠금 비밀번호 (비우면 키 없이)', autocomplete: 'off', spellcheck: false });
    row.append(make('span', '', conn.name), input);
    row.title = conn.endpoint;
    return { conn, row, input };
  });
  const unlockBox = make('div', 'ssh-form');
  if (unlockFields.length) unlockBox.append(make('div', 'menu-caption', '잠금 비밀번호로 잠근 S3 접속 정보'), ...unlockFields.map((field) => field.row));
  pickS3.input.onchange = () => { unlockBox.hidden = !pickS3.input.checked; };

  const problem = make('p', 'form-problem', '');
  const go = make('button', 'ssh-go', '내보내기…');
  const cancel = make('button', '', '취소');
  const buttons = make('div', 'ssh-buttons');
  buttons.append(go, cancel);
  const note = make('p', 'note', '암호화된 파일과 암호화 토큰을 만듭니다. 가져올 때 둘 다 필요합니다.');
  const close = openPopup('접속 정보 내보내기', [picks, unlockBox, note, problem, buttons]);
  cancel.onclick = () => close();
  let busy = false;
  go.onclick = async () => {
    if (busy) return;
    problem.textContent = '';
    if (!pickS3.input.checked && !pickSsh.input.checked) { problem.textContent = '내보낼 것을 선택하세요.'; return; }
    const unlock = {};
    if (pickS3.input.checked) for (const field of unlockFields) if (field.input.value) unlock[field.conn.id] = field.input.value;
    busy = true;
    go.disabled = true;
    try {
      const done = await invoke('conns_export', { s3: pickS3.input.checked, ssh: pickSsh.input.checked, unlock });
      for (const field of unlockFields) field.input.value = '';
      if (!done) return; // 저장할 곳을 고르지 않았다: 창은 그대로 둔다.
      const what = [done.s3 ? `S3 ${count(done.s3)}개` : '', done.ssh ? `SSH ${count(done.ssh)}개` : ''].filter(Boolean).join(', ');
      setStatus(`접속 정보를 내보냈습니다(${what}): ${done.path}`);
      showToken(done);
    } catch (err) {
      if (problem.isConnected) problem.textContent = String(err);
      else setStatus(String(err));
    } finally {
      busy = false;
      go.disabled = false;
    }
  };
}

/** 내보내기를 마친 창: 파일 자리와 암호화 토큰(이 창에서만 보인다). */
function showToken(done) {
  const { invoke, make, openPopup, setStatus } = api;
  const token = make('input', 'conns-token');
  Object.assign(token, { value: done.token, readOnly: true, spellcheck: false });
  token.onfocus = () => token.select();
  const copy = make('button', '', '토큰 복사');
  copy.onclick = () => invoke('clipboard_write_secret', { text: done.token })
    .then(() => setStatus('암호화 토큰을 복사했습니다.'))
    .catch((err) => setStatus(String(err)));
  const tokenRow = make('div', 'ssh-field');
  tokenRow.append(make('span', '', '암호화 토큰'), token, copy);
  const fileRow = make('div', 'ssh-field');
  const file = make('span', 'conns-file', done.path);
  fileRow.append(make('span', '', '파일'), file);
  const nodes = [
    make('div', 'ssh-form', ''),
    make('p', 'note conns-warning', '토큰은 다시 볼 수 없습니다. 복사해 두고, 파일과 다른 경로로 전달하세요.'),
  ];
  nodes[0].append(fileRow, tokenRow);
  if (done.missing.length) {
    const list = make('div', 's3-conflicts');
    for (const line of done.missing) list.append(make('div', '', line));
    nodes.push(make('div', 'menu-caption', '키나 비밀번호 없이 내보낸 것'), list);
  }
  const ok = make('button', 'ssh-go', '닫기');
  const row = make('div', 'ssh-buttons');
  row.append(ok);
  nodes.push(row);
  const close = openPopup('접속 정보를 내보냈습니다', nodes);
  // 닫을 때 화면에 남은 토큰을 지운다.
  const forget = () => { token.value = ''; done.token = ''; };
  ok.onclick = () => { forget(); close(); };
  whenClosed(token, forget);
  token.focus();
}

/**
 * 접속 정보 가져오기: 암호화된 파일과 암호화 토큰을 받아 열고, 무엇이 들어올지 보여 준 뒤 [가져오기]를 누르면 저장한다.
 * 창이 닫힐 때 끝나는 약속을 돌려준다(가져왔으면 참).
 */
export function importConnections() {
  const { invoke, make, openPopup, setStatus } = api;
  let path = '';
  const fileName = make('span', 'conns-file dim', '선택한 파일 없음');
  const pick = make('button', '', '파일 선택…');
  const fileRow = make('div', 'ssh-field');
  fileRow.append(make('span', '', '파일'), fileName, pick);
  const tokenRow = make('label', 'ssh-field');
  const token = make('input', 'conns-token');
  Object.assign(token, { type: 'password', placeholder: '내보낼 때 받은 32글자', autocomplete: 'off', spellcheck: false });
  tokenRow.append(make('span', '', '암호화 토큰'), token);
  const form = make('div', 'ssh-form');
  form.append(fileRow, tokenRow);
  const body = make('div', 'conns-body');
  const problem = make('p', 'form-problem', '');
  const go = make('button', 'ssh-go', '열기');
  const cancel = make('button', '', '취소');
  const buttons = make('div', 'ssh-buttons');
  buttons.append(go, cancel);
  const close = openPopup('접속 정보 가져오기', [
    make('p', 'note', '내보내기로 받은 암호화된 파일과 암호화 토큰을 입력하세요.'),
    form, body, problem, buttons,
  ]);
  let imported = false;
  const finished = new Promise((resolve) => whenClosed(form, () => { token.value = ''; resolve(imported); }));
  cancel.onclick = () => close();
  pick.onclick = async () => {
    const chosen = await invoke('conns_import_pick').catch(() => null);
    if (!chosen) return;
    path = chosen;
    fileName.textContent = chosen;
    fileName.classList.remove('dim');
    fileName.title = chosen;
    seen = null;
    body.replaceChildren();
    go.textContent = '열기';
    go.className = 'ssh-go';
    token.focus();
  };
  token.addEventListener('input', () => { if (seen) { seen = null; body.replaceChildren(); go.textContent = '열기'; go.className = 'ssh-go'; } });
  token.addEventListener('keydown', (ev) => { if (ev.key === 'Enter' && !ev.isComposing) { ev.preventDefault(); go.click(); } });

  let seen = null; // 연 결과(미리 보기). 있으면 [가져오기]가 저장한다.
  let busy = false;
  go.onclick = async () => {
    if (busy) return;
    problem.textContent = '';
    if (!path) { problem.textContent = '파일을 선택하세요.'; pick.focus(); return; }
    if (!token.value.trim()) { problem.textContent = '암호화 토큰을 입력하세요.'; token.focus(); return; }
    busy = true;
    go.disabled = true;
    try {
      if (!seen) {
        seen = await invoke('conns_import_open', { path, token: token.value });
        if (!seen.s3.length && !seen.ssh.length) { problem.textContent = '파일에 가져올 접속 정보가 없습니다.'; seen = null; return; }
        showPreview(seen);
        return;
      }
      const done = await invoke('conns_import_apply', { path: seen.path, digest: seen.digest, token: token.value });
      imported = true;
      const parts = [];
      if (done.s3_added || done.s3_replaced) parts.push(`S3 추가 ${count(done.s3_added)}개·덮어쓰기 ${count(done.s3_replaced)}개`);
      if (done.ssh_added || done.ssh_replaced) parts.push(`SSH 추가 ${count(done.ssh_added)}개·덮어쓰기 ${count(done.ssh_replaced)}개`);
      setStatus(`접속 정보를 가져왔습니다: ${parts.join(', ')}`);
      for (const fn of listeners) { try { fn(); } catch { /* 목록 새로 읽기 실패는 그 화면이 알린다 */ } }
      if (form.isConnected) close();
    } catch (err) {
      if (form.isConnected) problem.textContent = String(err);
      else setStatus(String(err));
      // 한쪽(S3)만 들어가고 실패했을 수 있다: 목록을 다시 읽게 한다.
      if (seen) for (const fn of listeners) { try { fn(); } catch { /* 무시 */ } }
    } finally {
      busy = false;
      go.disabled = false;
    }
  };

  /** 연 파일에 든 것을 보여 주고 단추를 [가져오기]로 바꾼다. */
  function showPreview(preview) {
    const state = (replaces) => (replaces ? '덮어쓰기' : '추가');
    const list = make('div', 'conns-list');
    if (preview.s3.length) {
      list.append(make('div', 'menu-caption', `S3 접속 정보 ${count(preview.s3.length)}개`));
      for (const conn of preview.s3) {
        const row = make('div', `conns-row${conn.replaces ? ' replace' : ''}`);
        row.append(make('span', 'conns-state', state(conn.replaces)), make('span', 'conns-name', `⛁ ${conn.name}`),
          make('span', 'conns-note', [conn.endpoint, conn.keys ? '' : '키 없음', conn.unlocks ? '잠금 비밀번호 해제' : '', conn.insecure ? '인증서 확인 안 함' : ''].filter(Boolean).join(' · ')));
        if (conn.unlocks || conn.insecure) row.classList.add('warn');
        list.append(row);
      }
    }
    if (preview.ssh.length) {
      list.append(make('div', 'menu-caption', `SSH 서버 ${count(preview.ssh.length)}개`));
      for (const host of preview.ssh) {
        const account = `${host.user ? `${host.user}@` : ''}${host.host}${host.port ? `:${host.port}` : ''}`;
        const row = make('div', `conns-row${host.replaces ? ' replace' : ''}`);
        row.append(make('span', 'conns-state', state(host.replaces)), make('span', 'conns-name', `⇌ ${host.name || account}`),
          make('span', 'conns-note', [host.name ? account : '', host.password ? '비밀번호 있음' : ''].filter(Boolean).join(' · ')));
        list.append(row);
      }
    }
    const replacing = preview.s3.filter((c) => c.replaces).length + preview.ssh.filter((h) => h.replaces).length;
    body.replaceChildren(
      ...(preview.exported_at ? [make('div', 'menu-caption', `내보낸 시각: ${preview.exported_at}`)] : []),
      list,
      make('p', 'note', `${replacing ? '같은 이름·주소의 S3 접속 정보와 같은 계정의 SSH 서버는 덮어씁니다. ' : ''}키와 비밀번호는 이 PC의 Windows 계정으로 암호화해 저장합니다.`),
    );
    go.className = replacing ? 's3-danger' : 'ssh-go';
    go.textContent = replacing ? `가져오기 (${count(replacing)}개 덮어쓰기)` : '가져오기';
  }

  return finished;
}
