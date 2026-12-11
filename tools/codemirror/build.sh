#!/bin/sh
# CodeMirror 6 묶음(ui/vendor/codemirror/cm.js)을 다시 만든다. 저장소 맨 위 폴더에서 돌린다(Git Bash).
#   sh tools/codemirror/build.sh
# 판 번호는 entry.js에, 옮겨 오는 의존성의 판은 deno.lock에 고정해 두었다. --frozen-lockfile이라 판이 바뀌면 멈춘다
# (판을 올릴 때는 entry.js를 고치고 이 줄에서 --frozen-lockfile을 잠깐 빼고 돌린 뒤 다시 넣는다. 자세한 것은 README.md).
set -e
cd "$(dirname "$0")/../.."
out=ui/vendor/codemirror/cm.js
# Rust 파서를 먼저 만든다: lezer-rust/rust.grammar(@lezer/rust 1.0.3 문법, 한글 이름을 받게 고침) → lezer-rust/parser.js.
# 생성기는 디버그용 환경 변수 LOG만 읽는다.
deno run --frozen-lockfile --lock=tools/codemirror/deno.lock --allow-read=tools/codemirror \
  --allow-write=tools/codemirror/lezer-rust --allow-env=LOG tools/codemirror/gen-rust.js
deno bundle --platform browser --minify --frozen-lockfile --lock=tools/codemirror/deno.lock \
  -o "$out" tools/codemirror/entry.js
# @lezer/lr는 모듈을 읽을 때 디버그용 환경 변수(process.env.LOG)를 본다. 브라우저에는 process가 없어 상관없지만,
# 저장소의 JS 문법 확인(`deno run --allow-read ui/main.js`)에서는 Deno가 환경 변수 권한을 요구하며 멈춘다. 그 식을 거짓으로 바꾼다.
pattern='typeof process<"u"&&process.env&&/\\bparse\\b/.test(process.env.LOG)'
count=$(grep -o -F "$(printf '%s' "$pattern" | sed 's/\\\\/\\/g')" "$out" | wc -l)
if [ "$count" -ne 1 ]; then echo "경고: @lezer/lr의 LOG 식을 찾지 못했습니다($count). 판이 바뀌었으면 이 줄을 고치세요"; exit 1; fi
sed -i 's|typeof process<"u"&&process.env&&/\\bparse\\b/.test(process.env.LOG)|!1|' "$out"
if grep -q "process.env" "$out"; then echo "경고: process.env가 남아 있습니다"; exit 1; fi
# @codemirror/state가 한 벌만 들어갔는지 본다(두 벌이면 이 글이 네 번 나온다).
count=$(grep -o "Unrecognized extension value" "$out" | wc -l)
if [ "$count" -ne 2 ]; then echo "경고: @codemirror/state가 여러 벌 들어간 것 같습니다($count)"; exit 1; fi
# CSP(script-src 'self')에서 돌아야 한다: eval·new Function이 없어야 한다.
if grep -q "new Function\|eval(" "$out"; then echo "경고: eval이 들어 있습니다"; exit 1; fi
echo "만들었습니다: $out"
