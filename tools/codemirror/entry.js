// CodeMirror 6 묶음의 입력 파일. Rust 프로젝트 항목(ui/rust*.js)이 쓰는 것을 한 파일(ui/vendor/codemirror/cm.js, ESM)로 묶는다.
//
// 판 번호를 모두 고정한다. @codemirror/state·view는 묶음에 한 벌만 들어가야 한다(두 벌이면 "Unrecognized extension value" 오류):
// 옮겨 오는 의존성(lint·autocomplete가 쓰는 view 등)도 같은 판으로 풀리도록 deno.lock을 함께 둔다. 다시 만드는 법은 README.md.
//
// 2·3단계가 쓸 것(자동완성, 린트, 찾기, 툴팁, 데코레이션 등)도 미리 내보낸다. 내보내는 이름은 각 패키지의 공개 API 그대로다.

export * from 'npm:@codemirror/state@6.7.6';
export * from 'npm:@codemirror/view@6.44.2';
export * from 'npm:@codemirror/language@6.13.1';
export * from 'npm:@codemirror/commands@6.11.2';
export * from 'npm:@codemirror/search@6.7.3';
export * from 'npm:@codemirror/autocomplete@6.20.4';
export * from 'npm:@codemirror/lint@6.9.8';
export { tags, Tag, styleTags, highlightTree, highlightCode, classHighlighter, tagHighlighter } from 'npm:@lezer/highlight@1.2.5';
export { NodeProp, Tree, TreeCursor, IterMode } from 'npm:@lezer/common@1.5.7';
// 언어: Rust(Lezer 문법), JSON(Lezer 문법), TOML·Markdown(옛 방식 모드 + StreamLanguage — StreamLanguage는 @codemirror/language가 내보낸다)
// Rust는 @codemirror/lang-rust 6.0.2를 옮긴 lang-rust.js다: @lezer/rust 1.0.3 문법의 식별자 규칙을 고쳐(한글 이름) 다시 만든 파서를 쓴다.
export { rust, rustLanguage } from './lang-rust.js';
export { json, jsonLanguage, jsonParseLinter } from 'npm:@codemirror/lang-json@6.0.2';
export { toml } from 'npm:@codemirror/legacy-modes@6.5.5/mode/toml';
// Java 프로젝트용: Java(Lezer 문법 — @lezer/java의 식별자 규칙이 이미 U+00A1 이상을 받아 한글 이름을 고칠 필요가 없다),
// XML(pom.xml 등), YAML(application.yml), properties(application.properties — 옛 방식 모드라 StreamLanguage.define(properties)로 쓴다).
export { java, javaLanguage } from 'npm:@codemirror/lang-java@6.0.3';
export { xml, xmlLanguage } from 'npm:@codemirror/lang-xml@6.1.0';
export { yaml, yamlLanguage } from 'npm:@codemirror/lang-yaml@6.1.4';
export { properties } from 'npm:@codemirror/legacy-modes@6.5.5/mode/properties';
