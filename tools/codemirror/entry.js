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
export { NodeProp, NodeType, NodeSet, Parser, Tree, TreeCursor, IterMode, parseMixed } from 'npm:@lezer/common@1.5.7';
// 언어: Rust(Lezer 문법), JSON(Lezer 문법), TOML(옛 방식 모드 + StreamLanguage — StreamLanguage는 @codemirror/language가 내보낸다)
// Rust는 @codemirror/lang-rust 6.0.2를 옮긴 lang-rust.js다: @lezer/rust 1.0.3 문법의 식별자 규칙을 고쳐(한글 이름) 다시 만든 파서를 쓴다.
export { rust, rustLanguage } from './lang-rust.js';
export { json, jsonLanguage, jsonParseLinter } from 'npm:@codemirror/lang-json@6.0.2';
export { toml } from 'npm:@codemirror/legacy-modes@6.5.5/mode/toml';
// Java 프로젝트용: Java(Lezer 문법 — @lezer/java의 식별자 규칙이 이미 U+00A1 이상을 받아 한글 이름을 고칠 필요가 없다),
// XML(pom.xml 등), YAML(application.yml). properties 모드는 이제 화면이 쓰지 않지만(ui/rust-langs.js의 설정 모드) 내보내던 이름이라 둔다.
export { java, javaLanguage } from 'npm:@codemirror/lang-java@6.0.3';
export { xml, xmlLanguage } from 'npm:@codemirror/lang-xml@6.1.0';
export { yaml, yamlLanguage, yamlFrontmatter } from 'npm:@codemirror/lang-yaml@6.1.4';
export { properties } from 'npm:@codemirror/legacy-modes@6.5.5/mode/properties';
// 프로젝트 안의 다른 파일들(ui/rust-langs.js가 쓴다). Lezer 문법:
export { javascript, javascriptLanguage, typescriptLanguage, jsxLanguage, tsxLanguage } from 'npm:@codemirror/lang-javascript@6.2.5';
export { html, htmlLanguage } from 'npm:@codemirror/lang-html@6.4.12';
export { css, cssLanguage } from 'npm:@codemirror/lang-css@6.3.1';
export { sass, sassLanguage } from 'npm:@codemirror/lang-sass@6.0.2';
export { less, lessLanguage } from 'npm:@codemirror/lang-less@6.0.2';
export { vue, vueLanguage } from 'npm:@codemirror/lang-vue@0.1.3';
export { sql, SQLDialect, StandardSQL, MySQL } from 'npm:@codemirror/lang-sql@6.10.0';
export { python, pythonLanguage } from 'npm:@codemirror/lang-python@6.2.1';
export { go, goLanguage } from 'npm:@codemirror/lang-go@6.0.1';
export { php, phpLanguage } from 'npm:@codemirror/lang-php@6.0.2';
export { cpp, cppLanguage } from 'npm:@codemirror/lang-cpp@6.0.3';
export { markdown, markdownLanguage } from 'npm:@codemirror/lang-markdown@6.5.3';
// 옛 방식 모드(StreamLanguage.define(…)으로 쓴다):
export { shell } from 'npm:@codemirror/legacy-modes@6.5.5/mode/shell';
export { powerShell } from 'npm:@codemirror/legacy-modes@6.5.5/mode/powershell';
export { groovy } from 'npm:@codemirror/legacy-modes@6.5.5/mode/groovy';
export { kotlin, scala, csharp, dart, objectiveC } from 'npm:@codemirror/legacy-modes@6.5.5/mode/clike';
export { ruby } from 'npm:@codemirror/legacy-modes@6.5.5/mode/ruby';
export { lua } from 'npm:@codemirror/legacy-modes@6.5.5/mode/lua';
export { perl } from 'npm:@codemirror/legacy-modes@6.5.5/mode/perl';
export { swift } from 'npm:@codemirror/legacy-modes@6.5.5/mode/swift';
export { protobuf } from 'npm:@codemirror/legacy-modes@6.5.5/mode/protobuf';
export { cmake } from 'npm:@codemirror/legacy-modes@6.5.5/mode/cmake';
export { velocity } from 'npm:@codemirror/legacy-modes@6.5.5/mode/velocity';
export { jinja2 } from 'npm:@codemirror/legacy-modes@6.5.5/mode/jinja2';
export { r } from 'npm:@codemirror/legacy-modes@6.5.5/mode/r';
