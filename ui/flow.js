// 세션·실행의 출력을 화면이 받았다고 앱에 알리기(흐름 조절).
//
// 앱은 화면이 받았다고 하지 않은 출력이 어느 만큼(cypher-pty의 FLOW_LIMIT) 쌓이면 더 읽지 않는다. 이것이 없으면 출력이 몰릴 때
// 화면으로 오는 길에 조각이 끝없이 쌓여, 저장 같은 다른 명령까지 그 뒤에서 기다리느라 앱이 멈춘 것처럼 된다.
// 화면에 그리는 것이 밀릴 때 멈추는 것(session_pause)은 따로 있다.

/** 조각 하나에 더하는 무게. cypher-pty의 flow_cost와 같아야 한다. */
const CHUNK = 1024;
/** 이만큼 모이면 알린다. 앱의 한도(256KB)보다 넉넉히 작아야 서로 기다리지 않는다. */
const EVERY = 64 << 10;

/** 출력 통로 하나의 알림이. 번호를 알기 전에 온 것은 모아 두었다가 start에서 알린다. */
export function receipts(invoke) {
  let id = null, owed = 0;
  const send = () => {
    if (id == null || !owed) return;
    const amount = owed;
    owed = 0;
    invoke('session_ack', { id, amount }).catch(() => {});
  };
  return {
    /** 조각 하나(length바이트)를 받았다. 버리는 것이어도 부른다. */
    got(length) { owed += length + CHUNK; if (owed >= EVERY) send(); },
    /** 세션 번호를 알았다. */
    start(value) { id = value; send(); },
  };
}
