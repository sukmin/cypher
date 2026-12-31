// 실행 중인 작업이 있는 항목이나 Cypher를 닫으려 할 때 묻는 창.
//
// confirm()을 쓰지 않는다: 그것이 떠 있는 동안에는 화면 전체가 멈춰 다른 세션의 출력이 밀리고, 닫기 요청이 또 왔을 때
// 답하지 못해 앱이 화면이 멎은 것으로 안다(quit.rs). 처음 초점은 [취소]에 둔다: 치던 글의 Enter로 닫히지 않는다.

const $ = (id) => document.getElementById(id);
let done = null; // 지금 떠 있는 물음의 답을 받을 곳

/** 묻는 중인지. */
export const leaveAsked = () => !!done;

/** 떠 있는 물음을 다시 눈에 띄게 한다(닫기를 또 눌렀을 때). */
export function nudgeLeave() {
  const dialog = $('leave');
  dialog.classList.remove('nudge');
  void dialog.offsetWidth; // 움직임을 처음부터 다시 보여 준다
  dialog.classList.add('nudge');
  $('leave-no').focus();
}

/**
 * 닫을지 묻는다. 닫으라고 하면 참.
 * rows: [{ name, group, what }] 중지되거나 사라지는 것. 이미 묻고 있으면 앞선 물음은 취소로 끝내고 이 물음을 띄운다.
 */
export function askLeave({ make, title, note, rows, ok = '닫기' }) {
  return new Promise((resolve) => {
    done?.(false);
    const dialog = $('leave');
    $('leave-title').textContent = title;
    $('leave-note').textContent = note;
    $('leave-rows').replaceChildren(...rows.map(({ name, group, what }) => {
      const row = make('div', 'leave-row'), head = make('div', 'leave-head');
      head.append(make('b', '', name));
      if (group) head.append(make('span', '', group));
      row.append(head, make('div', 'leave-what', what));
      return row;
    }));
    $('leave-yes').textContent = ok;
    const finish = (yes) => {
      if (done !== finish) return; // 이 물음은 이미 끝났고, 창은 다른 물음의 것이다.
      done = null;
      resolve(yes);
    };
    done = finish;
    $('leave-yes').onclick = () => { finish(true); dialog.close(); };
    $('leave-no').onclick = () => dialog.close();
    dialog.onclose = () => finish(false); // [취소], Esc
    dialog.classList.remove('nudge');
    if (!dialog.open) dialog.showModal();
    $('leave-no').focus();
  });
}
