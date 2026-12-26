// 난수·토큰 만들기(화면과 상관없는 계산만). 화면은 random.js.
//
// - 난수는 모두 `crypto.getRandomValues`(운영체제의 암호학적 난수)에서 온다. `Math.random`은 쓰지 않는다.
// - 고를 때는 나머지 연산으로 줄이지 않고, 고르게 나누어지지 않는 끝부분을 버리고 다시 뽑는다(나머지로 줄이면 앞쪽 값이 더 자주 나온다).

export const MODES = ['password', 'token', 'id', 'number'];
export const TOKEN_FORMATS = ['hex', 'base64', 'base64url'];
export const ID_KINDS = ['uuid4', 'uuid7', 'ulid'];
export const LIMITS = { count: 1000, length: 256, bytes: 512, symbols: 64, digits: 30 };

const LOWER = 'abcdefghijklmnopqrstuvwxyz';
const UPPER = LOWER.toUpperCase();
const DIGIT = '0123456789';
const DEFAULT_SYMBOLS = '!@#$%^&*()-_=+[]{};:,.?';
const LOOKALIKE = new Set('0Oo1lI|'); // 글꼴에 따라 서로 구별하기 어려운 글자
const CROCKFORD = '0123456789ABCDEFGHJKMNPQRSTVWXYZ'; // ULID의 글자(I·L·O·U가 없다)

/** 처음 만들 때의 설정. */
export const defaults = () => ({
  mode: 'password',
  count: 5,
  password: { length: 20, lower: true, upper: true, digit: true, symbol: true, symbols: DEFAULT_SYMBOLS, clear: false },
  token: { bytes: 32, format: 'hex' },
  id: { kind: 'uuid4', upper: false, plain: false },
  number: { min: '1', max: '100', unique: false, sort: false },
});

/** 적어 둔 설정(배치 기억, 남에게서 받은 템플릿 파일)에서 알아듣는 것만 고른다. 만든 값은 설정에 없다. */
export function cleanOptions(from) {
  const out = defaults();
  if (!from || typeof from !== 'object') return out;
  const whole = (value, low, high, fallback) => (Number.isInteger(value) && value >= low && value <= high ? value : fallback);
  const pick = (value, list, fallback) => (list.includes(value) ? value : fallback);
  const flags = (target, given, names) => { for (const name of names) if (typeof given?.[name] === 'boolean') target[name] = given[name]; };
  out.mode = pick(from.mode, MODES, out.mode);
  out.count = whole(from.count, 1, LIMITS.count, out.count);
  out.password.length = whole(from.password?.length, 1, LIMITS.length, out.password.length);
  flags(out.password, from.password, ['lower', 'upper', 'digit', 'symbol', 'clear']);
  if (typeof from.password?.symbols === 'string') out.password.symbols = from.password.symbols.slice(0, LIMITS.symbols);
  out.token.bytes = whole(from.token?.bytes, 1, LIMITS.bytes, out.token.bytes);
  out.token.format = pick(from.token?.format, TOKEN_FORMATS, out.token.format);
  out.id.kind = pick(from.id?.kind, ID_KINDS, out.id.kind);
  flags(out.id, from.id, ['upper', 'plain']);
  for (const end of ['min', 'max']) if (typeof from.number?.[end] === 'string') out.number[end] = from.number[end].slice(0, LIMITS.digits + 12);
  flags(out.number, from.number, ['unique', 'sort']);
  return out;
}

// ───────────────────────── 고르게 뽑기 ─────────────────────────

const pool = new Uint32Array(1024); // 한 글자마다 운영체제에 묻지 않게 조금씩 받아 둔다. 쓴 자리는 지운다.
let left = 0;
function word() {
  if (!left) { crypto.getRandomValues(pool); left = pool.length; }
  const value = pool[--left];
  pool[left] = 0;
  return value;
}

/** 0 이상 `n` 미만의 정수를 고르게(1 ≤ n ≤ 2^32). */
export function below(n) {
  const limit = 2 ** 32 - (2 ** 32 % n);
  let value;
  do value = word(); while (value >= limit);
  return value % n;
}

/** 0 이상 `n` 미만의 큰 정수(BigInt)를 고르게. */
export function belowBig(n) {
  const bits = (n - 1n).toString(2).length;
  const bytes = new Uint8Array(Math.ceil(bits / 8));
  const mask = (1n << BigInt(bits)) - 1n;
  for (;;) {
    crypto.getRandomValues(bytes);
    let value = 0n;
    for (const byte of bytes) value = (value << 8n) | BigInt(byte);
    value &= mask;
    if (value < n) return value;
  }
}

const randomBytes = (size) => crypto.getRandomValues(new Uint8Array(size));
const toHex = (bytes) => Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');

// ───────────────────────── 비밀번호 ─────────────────────────

/** 켜 둔 글자 묶음들. 묶음끼리 겹치는 글자는 앞의 묶음에만 둔다(기호 칸에 글자를 적은 경우 등). */
function charsets({ lower, upper, digit, symbol, symbols, clear }) {
  const seen = new Set();
  return [lower && LOWER, upper && UPPER, digit && DIGIT, symbol && symbols].filter((set) => typeof set === 'string').map((set) => {
    const list = [];
    for (const ch of set) {
      if (/\s/.test(ch) || seen.has(ch) || (clear && LOOKALIKE.has(ch))) continue;
      seen.add(ch);
      list.push(ch);
    }
    return list;
  });
}

function passwords(options, count) {
  const { length } = options;
  const sets = charsets(options);
  if (!sets.length) return { error: '글자 종류를 하나 이상 선택하세요.' };
  if (sets.some((set) => !set.length)) return { error: '사용할 기호를 입력하세요.' };
  if (length < sets.length) return { error: `글자 종류가 ${sets.length}가지라 길이는 ${sets.length} 이상이어야 합니다.` };
  const all = sets.flat();
  const owner = new Map(sets.flatMap((set, index) => set.map((ch) => [ch, index])));
  const one = () => {
    // 고른 종류가 모두 들어간 것이 나올 때까지 통째로 다시 뽑는다(모자란 종류를 끼워 넣으면 고르지 않게 된다).
    for (;;) {
      const chars = Array.from({ length }, () => all[below(all.length)]);
      if (new Set(chars.map((ch) => owner.get(ch))).size === sets.length) return chars.join('');
    }
  };
  // 경우의 수: 모든 종류가 한 번 이상 나오는 것만 센다(포함·배제).
  let share = 0;
  for (let mask = 0; mask < 1 << sets.length; mask++) {
    let missing = 0, sign = 1;
    sets.forEach((set, index) => { if (mask & (1 << index)) { missing += set.length; sign = -sign; } });
    share += sign * (1 - missing / all.length) ** length;
  }
  return { values: Array.from({ length: count }, one), bits: Math.max(0, length * Math.log2(all.length) + Math.log2(share)) };
}

// ───────────────────────── 토큰 ─────────────────────────

function tokens({ bytes, format }, count) {
  const one = () => {
    const raw = randomBytes(bytes);
    if (format === 'hex') return toHex(raw);
    const text = btoa(String.fromCharCode(...raw));
    return format === 'base64url' ? text.replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '') : text;
  };
  return { values: Array.from({ length: count }, one), bits: bytes * 8 };
}

// ───────────────────────── UUID · ULID ─────────────────────────

const RANDOM_BITS = { uuid4: 122, uuid7: 74, ulid: 80 };

function ids({ kind, upper, plain }, count, now) {
  const time = BigInt(now);
  const ulid = () => {
    let value = time << 80n;
    for (const [index, byte] of randomBytes(10).entries()) value |= BigInt(byte) << BigInt(72 - 8 * index);
    let text = '';
    for (let shift = 125n; shift >= 0n; shift -= 5n) text += CROCKFORD[Number((value >> shift) & 31n)];
    return text;
  };
  const uuid = () => {
    const raw = randomBytes(16);
    if (kind === 'uuid7') for (let index = 0; index < 6; index++) raw[index] = Number((time >> BigInt(40 - 8 * index)) & 255n);
    raw[6] = (raw[6] & 0x0f) | (kind === 'uuid7' ? 0x70 : 0x40);
    raw[8] = (raw[8] & 0x3f) | 0x80;
    const hex = toHex(raw);
    const text = plain ? hex : `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
    return upper ? text.toUpperCase() : text;
  };
  const values = Array.from({ length: count }, kind === 'ulid' ? ulid : uuid);
  // 시각이 앞에 오는 것은 만든 차례와 정렬한 차례가 같게 놓는다(한꺼번에 만든 것은 시각이 모두 같다).
  if (kind !== 'uuid4') values.sort();
  return { values, bits: RANDOM_BITS[kind] };
}

// ───────────────────────── 숫자 ─────────────────────────

/** 적은 글을 정수로(쉼표는 자릿수 구분으로 본다). 정수가 아니면 null. */
export function parseWhole(text) {
  const plain = String(text).trim().replace(/,/g, '');
  return /^[+-]?\d+$/.test(plain) && plain.replace(/^[+-]/, '').length <= LIMITS.digits ? BigInt(plain.replace(/^\+/, '')) : null;
}

function numbers({ min, max, unique, sort }, count) {
  const low = parseWhole(min), high = parseWhole(max);
  if (low == null || high == null) return { error: `최솟값과 최댓값에 ${LIMITS.digits}자리 이하의 정수를 입력하세요.` };
  if (low > high) return { error: '최솟값이 최댓값보다 큽니다.' };
  const size = high - low + 1n;
  if (unique && size < BigInt(count)) return { error: `범위에 있는 정수가 ${size.toLocaleString()}개뿐이라 중복 없이 ${count}개를 뽑을 수 없습니다.` };
  let list;
  if (!unique) list = Array.from({ length: count }, () => low + belowBig(size));
  else if (size <= BigInt(count * 2)) {
    // 범위가 좁으면 섞어서 앞에서부터 꺼낸다(뽑은 것을 버리고 다시 뽑는 일이 많아지지 않게).
    const deck = Array.from({ length: Number(size) }, (_, index) => low + BigInt(index));
    for (let index = 0; index < count; index++) {
      const other = index + below(deck.length - index);
      [deck[index], deck[other]] = [deck[other], deck[index]];
    }
    list = deck.slice(0, count);
  } else {
    const seen = new Set();
    while (seen.size < count) seen.add(low + belowBig(size));
    list = [...seen];
  }
  if (sort) list.sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
  return { values: list.map(String), size };
}

/** 설정대로 만든다: `{ values, bits?, size? }` 또는 `{ error }`. */
export function generate(options, now = Date.now()) {
  const { mode, count } = options;
  if (mode === 'token') return tokens(options.token, count);
  if (mode === 'id') return ids(options.id, count, now);
  if (mode === 'number') return numbers(options.number, count);
  return passwords(options.password, count);
}
