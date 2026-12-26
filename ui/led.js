// 7세그먼트 숫자판. 값이 바뀔 때만 켜고 끄는 조각을 고친다(움직이는 효과는 두지 않는다: 늘 보이는 것이라 CPU를 쓰면 안 된다).

const NS = 'http://www.w3.org/2000/svg';
// 조각 이름: a 위, b 오른쪽 위, c 오른쪽 아래, d 아래, e 왼쪽 아래, f 왼쪽 위, g 가운데
const flat = (y) => `1.4,${y} 2.4,${y - 1} 7.6,${y - 1} 8.6,${y} 7.6,${y + 1} 2.4,${y + 1}`;
const tall = (x, y) => `${x},${y} ${x + 1},${y + 1} ${x + 1},${y + 6.2} ${x},${y + 7.2} ${x - 1},${y + 6.2} ${x - 1},${y + 1}`;
const SEGMENTS = { a: flat(1), b: tall(9, 1.4), c: tall(9, 9.4), d: flat(17), e: tall(1, 9.4), f: tall(1, 1.4), g: flat(9) };
const DIGITS = ['abcdef', 'bc', 'abdeg', 'abcdg', 'bcfg', 'acdfg', 'acdefg', 'abc', 'abcdefg', 'abcdfg'];
const PITCH = 13; // 숫자 하나의 너비와 사이

/** 숫자판을 만든다. `show(수)`: 자릿수를 넘으면 가장 큰 수로, 앞의 빈 자리는 꺼 둔다. */
export function createLed(places = 2) {
  const el = document.createElement('span');
  el.className = 'led';
  el.setAttribute('role', 'button'); // 누르면 작업 중인 세션의 목록이 뜬다(main.js)
  el.tabIndex = 0;
  const svg = document.createElementNS(NS, 'svg');
  svg.setAttribute('viewBox', `-1 -1 ${PITCH * places + 1} 20`);
  svg.setAttribute('aria-hidden', 'true');
  const digits = Array.from({ length: places }, (_, place) => {
    const digit = document.createElementNS(NS, 'g');
    digit.setAttribute('transform', `translate(${PITCH * place + 1.5} 0) skewX(-5)`);
    const parts = Object.entries(SEGMENTS).map(([name, points]) => {
      const part = document.createElementNS(NS, 'polygon');
      part.setAttribute('points', points);
      digit.append(part);
      return [name, part];
    });
    svg.append(digit);
    return parts;
  });
  el.append(svg);
  let shown = '';
  const show = (count) => {
    const text = String(Math.min(count, 10 ** places - 1)).padStart(places, ' ');
    if (text === shown) return;
    shown = text;
    digits.forEach((parts, place) => {
      const lit = DIGITS[text[place]] ?? ''; // 빈 자리는 모두 끈다
      for (const [name, part] of parts) part.classList.toggle('lit', lit.includes(name));
    });
  };
  return { el, show };
}
