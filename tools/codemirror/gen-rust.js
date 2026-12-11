// Rust 문법(lezer-rust/rust.grammar)으로 Lezer 파서(lezer-rust/parser.js, parser.terms.js)를 만든다. build.sh가 묶기 전에 부른다.
//   deno run --allow-read=tools/codemirror --allow-write=tools/codemirror/lezer-rust --allow-env=LOG \
//     --frozen-lockfile --lock=tools/codemirror/deno.lock tools/codemirror/gen-rust.js
//
// 문법은 @lezer/rust 1.0.3의 것을 가져와 식별자 규칙만 고쳤다(한글 이름). 생성기 판은 아래에 고정한다.
// 만든 파서는 @lezer/lr를 가져오는데, Deno가 묶을 수 있게 그 이름을 판을 고정한 npm: 주소로 바꿔 적는다
// (묶음 안의 @codemirror/language가 쓰는 것과 같은 판이어야 한 벌만 들어간다: deno.lock의 @lezer/lr).

import { buildParserFile } from 'npm:@lezer/generator@1.8.1';

const LR = 'npm:@lezer/lr@1.4.13';
const dir = new URL('./lezer-rust/', import.meta.url);
const grammar = await Deno.readTextFile(new URL('rust.grammar', dir));
const { parser, terms } = buildParserFile(grammar, { fileName: 'rust.grammar', moduleStyle: 'es' });

const head = '// 이 파일은 tools/codemirror/gen-rust.js가 lezer-rust/rust.grammar로 만든 것이다. 고치지 말고 문법을 고친 뒤 다시 만든다.\n';
const fixed = parser.replace(/from "@lezer\/lr"/g, `from "${LR}"`);
if (fixed === parser || /from "@lezer\//.test(fixed)) throw new Error('만든 파서의 @lezer/lr 가져오기를 찾지 못했습니다(생성기 판이 바뀌었으면 이 스크립트를 고치세요).');
await Deno.writeTextFile(new URL('parser.js', dir), head + fixed);
await Deno.writeTextFile(new URL('parser.terms.js', dir), head + terms);
console.log('만들었습니다: tools/codemirror/lezer-rust/parser.js, parser.terms.js');
