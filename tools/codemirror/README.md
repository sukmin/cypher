# CodeMirror 6 묶음

Rust 프로젝트 항목(`ui/rust*.js`)의 편집기는 CodeMirror 6이다. 화면은 번들러 없이 돌기 때문에 필요한 패키지를 한 파일(ESM)로 묶어
`ui/vendor/codemirror/cm.js`에 넣어 둔다. 라이선스는 `ui/vendor/codemirror/LICENSE`(모두 MIT).

## 다시 만들기

Node 없이 Deno(2.9 이상)의 `deno bundle`로 만든다. 저장소 맨 위 폴더에서:

```sh
sh tools/codemirror/build.sh
```

이것은 다음과 같다(Rust 파서를 먼저 만들고 묶는다).

```sh
deno run --frozen-lockfile --lock=tools/codemirror/deno.lock --allow-read=tools/codemirror \
  --allow-write=tools/codemirror/lezer-rust --allow-env=LOG tools/codemirror/gen-rust.js
deno bundle --platform browser --minify --frozen-lockfile --lock=tools/codemirror/deno.lock \
  -o ui/vendor/codemirror/cm.js tools/codemirror/entry.js
```

- `entry.js` — 묶을 패키지와 판 번호(모두 고정). 2·3단계가 쓸 것(자동완성·린트·찾기·툴팁·데코레이션)까지 미리 내보낸다.
- `deno.lock` — 옮겨 오는 의존성(`@lezer/lr`, `style-mod` 등)과 파서 생성기(`@lezer/generator` 1.8.1)의 판. 이것이 있어야 다시 만들어도 같은 것이 나온다.
- `lang-rust.js`, `lezer-rust/`, `gen-rust.js` — 고친 Rust 문법(아래 "Rust 문법" 절).
- `@codemirror/state`·`view`가 두 벌 들어가면 편집기가 "Unrecognized extension value" 오류로 뜨지 않는다. `build.sh`가 묶은 뒤에 확인한다.
- CSP가 `script-src 'self'`라 `eval`·`new Function`이 없어야 한다. 이것도 `build.sh`가 확인한다.
- `@lezer/lr`는 모듈을 읽을 때 디버그용 환경 변수(`process.env.LOG`)를 본다. 브라우저에서는 상관없지만 저장소의 JS 문법 확인
  (`deno run --no-check --allow-read ui/main.js`)이 환경 변수 권한을 요구하며 멈추므로, `build.sh`가 그 식 하나를 `!1`(거짓)로 바꾼다.

## 판을 올릴 때

1. `entry.js`의 판 번호를 고친다(같이 쓰는 패키지끼리 맞춘다: state·view·language·…).
2. `deno.lock`을 지우고 `--frozen-lockfile` 없이 한 번 돌려 새 잠금 파일을 만든다.
   Deno는 기본으로 올라온 지 24시간이 안 된 판을 쓰지 않는다(`--min-dep-age`). 그런 판은 고르지 않는다.
3. `build.sh`로 다시 만들고 `LICENSE`의 판 번호를 맞춘다.
4. 화면을 띄워 Rust 프로젝트 항목이 뜨는지, 한글 입력과 저장이 되는지 확인한다.

## Rust 문법(한글 이름)

`@lezer/rust` 1.0.3의 식별자 규칙은 ASCII·그리스 글자만 받아서 `fn 원_넓이()`, `let 넓이`가 오류 노드가 되고
강조·들여쓰기(몸통 4칸, 그 뒤 `#[test]` 0칸 등)가 틀렸다. 그래서 문법을 가져와 고친 파서를 묶는다.

- `lezer-rust/rust.grammar`, `tokens.js`, `highlight.js`, `LICENSE` — npm 패키지 `@lezer/rust@1.0.3`(MIT)의 `src/` 그대로이고,
  고친 곳은 "Cypher:"로 적었다: 식별자(`identBase`)가 U+00A1 이상의 글자를 받는다(빈칸·서식 문자·일반 구두점 U+2000~U+206F·
  U+3000~U+3003·BOM 등은 뺌 — Rust의 XID 규칙에 가깝게). 가져오는 이름은 Deno가 묶을 수 있게 `npm:…@판`과 `.js`로.
- `gen-rust.js` — `npm:@lezer/generator@1.8.1`로 `lezer-rust/parser.js`·`parser.terms.js`를 만든다(만든 파일도 저장소에 둔다).
  만든 파서의 `@lezer/lr` 가져오기는 `npm:@lezer/lr@1.4.13`으로 바꿔 적는다(묶음 안의 것과 같은 판이어야 한 벌만 들어간다).
  이 생성기는 원본 문법으로 돌리면 `@lezer/rust` 1.0.3에 든 파서와 똑같은 표를 만든다(판이 맞는지 확인한 방법).
- `lang-rust.js` — `@codemirror/lang-rust` 6.0.2(MIT)의 `dist/index.js`를 옮긴 것. 들여쓰기·접기·주석 설정은 그대로, 파서만 우리 것.
- 문법을 다시 가져올 때(판 올림): 새 `@lezer/rust`의 `src/`를 `lezer-rust/`에 덮고 "Cypher:" 고침을 다시 한 뒤 `build.sh`.
  `@codemirror/lang-rust`의 판을 올리면 `lang-rust.js`도 그 `dist/index.js`로 다시 옮긴다.

## Java 쪽 문법

Java 프로젝트 항목을 위해 Java·XML·YAML·properties를 더했다(판 고정: `@codemirror/lang-java` 6.0.3 + `@lezer/java` 1.2.4,
`@codemirror/lang-xml` 6.1.0 + `@lezer/xml` 1.0.7, `@codemirror/lang-yaml` 6.1.4 + `@lezer/yaml` 1.1.0, `@codemirror/legacy-modes` 6.5.5의
properties 모드). 이것들이 쓰는 state·view·language·autocomplete·`@lezer/common`·`@lezer/lr`·`@lezer/highlight`는 이미 묶던 판으로 풀린다
(`deno.lock`에는 위 여섯 패키지만 더해졌고 기존 판은 그대로다).

- Java는 고치지 않았다: `@lezer/java` 1.2.4의 식별자 규칙(`identifierChar { @asciiLetter | @digit | $[$_\u{a1}-\u{10ffff}] }`)이
  이미 한글을 받는다. 한글 클래스·메서드·변수 이름, 한글 주석·문자열·텍스트 블록(`"""`)·글자(`'가'`), 한글 타입 자리
  (`주문 a = new 주문();`, `List<주문>`, `(주문) x`, `instanceof 주문 o`)에서 오류 노드가 없음을 Deno로 확인했다
  (`target\java-ide\probe\lezer-check.ts`, `lezer-java-types.ts`). 한 가지 다른 점은 ASCII와 같다:
  `주문서비스.실행()`처럼 클래스 이름으로 부르는 앞부분은 타입이 아니라 변수 이름으로 강조된다(`OrderService.run()`도 같다).
- 묶음 크기: 540,234 → 621,635바이트(gzip 178,218 → 209,120).

| 파일 | 쓸 것 (모두 `ui/vendor/codemirror/cm.js`에서 가져온다) |
|---|---|
| `.java` | `java()` (언어 객체는 `javaLanguage`) |
| `pom.xml`, `.xml` | `xml()` (`xmlLanguage`). 태그 자동 닫기가 기본으로 켜진다(`xml({ autoCloseTags: false })`로 끔) |
| `.yml`, `.yaml` (`application.yml`) | `yaml()` (`yamlLanguage`) |
| `.properties` (`application.properties`) | `ui/rust-langs.js`의 설정 모드(묶음의 `properties`는 이름만 남겨 두었다) |

## 그 밖의 언어(HTML·Vue·JS·SQL·Dockerfile 등)

파일 이름 → 언어, 언어 → 문법, 상태줄 이름(`LANG_NAME`), 코드 블록 이름(`fenceOf`)은 모두 `ui/rust-langs.js`에 있다
(`ui/rust-editor.js`가 다시 내보낸다). 언어를 더할 때는 `entry.js`에 내보내기를 더해 묶고, 그 파일의 `TABLE`과 `BY_EXT`·`BY_NAME`에 적는다.

- Lezer 문법: `lang-javascript`(JS·TS·JSX·TSX), `lang-html`, `lang-css`, `lang-sass`, `lang-less`, `lang-vue`, `lang-sql`, `lang-python`,
  `lang-go`, `lang-php`, `lang-cpp`, `lang-markdown`. 옛 방식 모드(`legacy-modes` 6.5.5): shell, powershell, groovy, clike(Kotlin·Scala·C#·Dart·
  Objective-C), ruby, lua, perl, swift, protobuf, cmake, velocity, jinja2, r.
- `ui/rust-langs.js`에 직접 둔 모드: Dockerfile·nginx·diff(legacy-modes의 것은 가리는 것이 적거나 틀려서), Makefile, 배치 파일, 설정(.properties·.ini·.env),
  무시 목록, .http, 주석 있는 JSON.
- 템플릿(JSP·EJS·ERB·FreeMarker·Handlebars)은 `<% … %>`·`${ … }`·`{{ … }}`를 먼저 가르고 나머지만 이어서 HTML로 읽는다(`parseMixed`의 겹쳐 읽기, lang-php와 같은 방법).
- SQL은 따옴표 없는 한글 이름이 오류 노드가 되어, 파서에 ASCII가 아닌 글자를 영문자로 바꿔 읽힌다.
- 묶음 크기: 621,635 → 1,237,511바이트(gzip 209,120 → 424,831). `deno.lock`에는 새 패키지만 더해졌고 기존 판은 그대로다.

## 들어 있는 것

state, view, language, commands, search, autocomplete, lint, lang-rust(고친 것, 위), lang-json, lang-java, lang-xml, lang-yaml, 위 "그 밖의 언어"의 것,
@lezer/highlight(`tags` 등), @lezer/common(`NodeProp`·`Parser`·`parseMixed` 등). 이미 내보낸 이름은 빼지 않는다.
Markdown은 lang-html이 어차피 들어 있어 `lang-markdown`으로 한다(코드 블록 안도 그 언어로 칠한다). 편집 동작(목록 이어 쓰기 등)은 껐다.
