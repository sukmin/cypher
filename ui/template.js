// 워크스페이스 틀: 워크스페이스 하나(세션 폴더, 메모, 사이트 주소, HTTP 폴더 …)를 파일로 저장해 두고,
// 같은 종류의 업무를 시작할 때 한 번에 펼친다.
//
// 틀에 담기는 것: 터미널 세션(프로필과 폴더 — 대화는 담지 않고 새로 시작한다), 메모(글 또는 연결된 파일),
// 마인드맵(개요 글), 사이트(주소), HTTP(요청 폴더와 열어 둔 파일), 문서(파일 경로), 별칭·색.
// 이미지는 담지 않는다. 항목을 어떻게 담고 펼칠지는 main.js가 알고, 여기서는 목록 창과 저장소를 맡는다.

let api = null;
// { invoke, make, openPopup, ask, setStatus, notice, pickFolder(title) → 고른 폴더 | null, baseName,
//   current() → 지금 보고 있는 묶음 { name, list } | null,
//   pack(group) → { items, skipped, summary },
//   open(template, { group, cwd }) → Promise<{ made, skipped }> }

export function initTemplate(given) {
  api = given;
}

/** 저장한 때를 늘 같은 자릿수로 적는다(2026-11-13 18:00). */
function when(ms) {
  if (!ms) return '';
  const d = new Date(ms);
  const two = (n) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())} ${two(d.getHours())}:${two(d.getMinutes())}`;
}

/** 그 묶음을 틀로 저장한다. 이름을 묻고, 같은 이름의 틀이 있으면 바꿔 써도 되는지 묻는다. 저장했으면 참. */
export async function saveTemplate(group) {
  const { invoke, ask, setStatus, notice } = api;
  const packed = api.pack(group);
  if (!packed.items.length) {
    setStatus(`템플릿으로 저장할 항목이 없습니다${packed.skipped.length ? ` (${packed.skipped.join(' · ')})` : ''}.`);
    return false;
  }
  const name = await ask('템플릿 이름', '예: 결제 개편', group.root ? '' : group.name);
  if (!name) return false;
  try {
    const existing = await invoke('template_list');
    const same = existing.find((t) => t.name.toLowerCase() === name.toLowerCase());
    if (same && !confirm(`"${same.name}" 템플릿이 이미 있습니다. 덮어쓸까요?`)) return false;
    const path = await invoke('template_save', {
      name,
      body: { version: 1, name, savedAt: Date.now(), summary: packed.summary, items: packed.items },
    });
    // 이름만 다르게 적혀 다른 파일로 저장된 옛 틀은 지운다. 저장에 성공한 뒤에 지운다(먼저 지우면 저장이 실패했을 때 옛 틀만 사라진다).
    if (same && !path.toLowerCase().endsWith(`\\${same.file.toLowerCase()}`)) await invoke('template_remove', { file: same.file }).catch(() => {});
    setStatus(`템플릿으로 저장했습니다: ${name}${packed.skipped.length ? ` (담지 않은 것: ${packed.skipped.join(' · ')})` : ''}`);
    return true;
  } catch (err) {
    notice('템플릿을 저장하지 못했습니다', String(err));
    return false;
  }
}

/** 틀을 펼친다. `elsewhere`이면 폴더를 골라 모든 항목을 그 폴더에서 연다(같은 구성을 다른 폴더의 업무에 쓸 때). */
async function openTemplate(info, elsewhere) {
  const { invoke, ask, setStatus, notice } = api;
  let template;
  try {
    template = await invoke('template_read', { file: info.file });
  } catch (err) {
    return notice('템플릿을 열지 못했습니다', `${info.name}: ${err}`);
  }
  const dir = elsewhere ? await api.pickFolder('항목을 열 폴더') : null;
  if (elsewhere && !dir) return;
  const group = await ask(
    `"${info.name}" 템플릿을 적용할 워크스페이스 이름`,
    '기존 이름이면 그 워크스페이스에 추가', info.name,
  );
  if (!group) return;
  setStatus(`템플릿을 적용하는 중: ${info.name}…`);
  try {
    const { made, skipped } = await api.open(template, { group, cwd: dir });
    setStatus(`템플릿을 적용했습니다: ${info.name} → 워크스페이스 "${group}"에 항목 ${made}개${skipped.length ? ` — ${skipped.join(' · ')}` : ''}`);
  } catch (err) {
    notice('템플릿을 적용하지 못했습니다', `${info.name}: ${err}`);
  }
}

/** 워크스페이스 틀 창: 저장해 둔 틀을 펼치거나 지우고, 지금 보고 있는 묶음을 틀로 저장한다. */
export async function showTemplates() {
  const { invoke, make, openPopup, setStatus } = api;
  let list = [];
  try {
    list = await invoke('template_list');
  } catch (err) {
    return setStatus(`템플릿 목록을 읽지 못했습니다: ${err}`);
  }
  const rows = list.map((info) => {
    const row = make('div', 'row');
    const use = make('button', 'row-title', `◆ ${info.name}`);
    use.append(make('span', 'template-summary', `항목 ${info.items}개${info.summary ? ` · ${info.summary}` : ''}`));
    use.title = info.summary || `항목 ${info.items}개`;
    use.onclick = () => { close(); openTemplate(info, false); };
    const here = make('button', 'template-here', '다른 폴더에서…');
    here.title = '선택한 폴더에서 모든 항목 열기';
    here.onclick = () => { close(); openTemplate(info, true); };
    const remove = make('button', 'close', '×');
    remove.title = '이 템플릿 삭제';
    remove.onclick = async () => {
      if (!confirm(`"${info.name}" 템플릿을 삭제할까요?`)) return;
      try { await invoke('template_remove', { file: info.file }); } catch (err) { setStatus(String(err)); }
      close();
      showTemplates();
    };
    row.append(use, make('span', 'row-note', when(info.saved)), here, remove);
    return row;
  });
  const current = api.current();
  const save = make('button', 'row add', current ? `템플릿으로 저장… (${current.root ? '워크스페이스 없음' : current.name})` : '저장할 워크스페이스가 없습니다');
  save.disabled = !current;
  save.onclick = async () => { close(); if (await saveTemplate(current)) showTemplates(); };
  const folder = make('button', 'row add', '템플릿 폴더 열기');
  folder.onclick = () => invoke('template_folder').catch((err) => setStatus(String(err)));
  const close = openPopup('워크스페이스 템플릿', [
    ...rows,
    make('p', 'note', list.length
      ? '템플릿을 누르면 그 구성대로 워크스페이스를 만듭니다(세션은 새로 시작).'
      : '저장해 둔 템플릿이 없습니다. 워크스페이스를 템플릿으로 저장해 두면 같은 구성을 한 번에 만들 수 있습니다.'),
    save, folder,
  ]);
}
