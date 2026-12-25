//! SQL 글 다루기: 문장 나누기, 문장의 종류 가리기, 위험한 문장 알아보기, 보기 좋게 다시 쓰기(포맷).
//!
//! DB에는 닿지 않는다(실행은 앱의 `db` 모듈이 한다). 서버의 문법을 다 알지는 못하고, 글을 낱말로 잘라
//! 문장의 경계와 앞쪽 낱말을 보는 정도다. 그래서 판단이 틀릴 수 있는 곳은 안전한 쪽으로 기운다:
//! 모르는 문장은 "조회가 아님"으로 보고, 포맷은 낱말이 하나라도 달라지면 원문을 그대로 돌려준다.

/// 어느 DB의 SQL인지. 주석·문자열·이름 따옴표의 규칙과 문장을 나누는 규칙이 다르다.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dialect {
    Oracle,
    MySql,
    Sqlite,
}

/// 문장의 종류.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// 조회(SELECT, WITH … SELECT, MySQL의 SHOW·DESCRIBE·EXPLAIN, SQLite의 EXPLAIN과 읽기만 하는 PRAGMA).
    Query,
    /// 줄을 바꾸는 문장(INSERT, UPDATE, DELETE, MERGE, REPLACE).
    Dml,
    /// 객체를 만들거나 바꾸는 문장(CREATE, ALTER, DROP, TRUNCATE, GRANT …). 하던 일을 커밋한다(SQLite는 커밋하지 않는다).
    Ddl,
    Commit,
    Rollback,
    /// Oracle의 PL/SQL 블록(DECLARE, BEGIN).
    Block,
    /// 프로시저 부르기(CALL, Oracle의 EXEC).
    Call,
    /// 접속의 설정을 바꾸는 문장(ALTER SESSION, SET, USE, SQLite의 PRAGMA·ATTACH·DETACH).
    Session,
    Other,
}

/// 문장 하나. `start`·`end`는 원문에서의 바이트 자리이고 `text`는 그 사이의 글이다.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Statement {
    pub start: usize,
    pub end: usize,
    pub text: String,
    pub kind: Kind,
}

/// 실행하기 전에 한 번 더 물어야 하는 까닭.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Risk {
    /// WHERE가 없는 UPDATE·DELETE.
    NoWhere,
    Drop,
    Truncate,
}

// ───────────────────────── 낱말로 자르기 ─────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tok {
    Space,
    Comment,
    /// 문자열(`'…'`, MySQL의 `"…"`, Oracle의 `q'[…]'`).
    Text,
    /// 따옴표로 감싼 이름(Oracle의 `"…"`, MySQL의 `` `…` ``, SQLite는 둘 다와 `[…]`).
    Name,
    /// 낱말: 예약어, 이름, 바인드 변수(`:id`), MySQL 변수(`@x`).
    Word,
    Number,
    Punct,
}

#[derive(Clone, Copy, Debug)]
struct Token {
    kind: Tok,
    start: usize,
    end: usize,
}

/// 두 글자 이상인 연산자(긴 것부터 견준다).
const OPERATORS: [&str; 16] = ["<=>", "->>", "==", ":=", "<=", ">=", "<>", "!=", "^=", "||", "&&", "=>", "->", "<<", ">>", ".."];

fn is_word_byte(b: u8, dialect: Dialect) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80 || (b == b'#' && dialect == Dialect::Oracle)
}

fn line_end(bytes: &[u8], from: usize) -> usize {
    let from = from.min(bytes.len());
    bytes[from..].iter().position(|&b| b == b'\n').map_or(bytes.len(), |at| from + at)
}

/// 따옴표로 연 글이 끝나는 자리(닫는 따옴표의 다음). 따옴표를 두 번 쓰면 글자 하나다. 닫히지 않았으면 글의 끝.
fn quoted_end(bytes: &[u8], open: usize, quote: u8, backslash: bool) -> usize {
    let mut i = open + 1;
    while i < bytes.len() {
        if backslash && bytes[i] == b'\\' {
            i += 2;
        } else if bytes[i] == quote {
            if bytes.get(i + 1) == Some(&quote) {
                i += 2;
            } else {
                return i + 1;
            }
        } else {
            i += 1;
        }
    }
    bytes.len()
}

/// Oracle의 `q'[…]'` 문자열이 끝나는 자리. `open`은 `'`의 자리다.
fn q_quoted_end(source: &str, open: usize) -> usize {
    let rest = &source[open + 1..];
    let Some(mark) = rest.chars().next() else { return source.len() };
    let close = match mark {
        '[' => ']',
        '{' => '}',
        '(' => ')',
        '<' => '>',
        other => other,
    };
    let body = open + 1 + mark.len_utf8();
    let pattern = format!("{close}'");
    source[body..].find(&pattern).map_or(source.len(), |at| body + at + pattern.len())
}

fn number_end(bytes: &[u8], from: usize) -> usize {
    let mut i = from;
    let mut dot = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_alphanumeric() || b == b'_' {
            i += 1;
        } else if b == b'.' && !dot && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
            dot = true;
            i += 1;
        } else if (b == b'+' || b == b'-')
            && i > from
            && matches!(bytes[i - 1], b'e' | b'E')
            && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)
            && bytes[from..i - 1].iter().all(|b| b.is_ascii_digit() || *b == b'.')
        {
            i += 1;
        } else {
            break;
        }
    }
    i
}

fn lex(source: &str, dialect: Dialect) -> Vec<Token> {
    let bytes = source.as_bytes();
    let mysql = dialect == Dialect::MySql;
    let sqlite = dialect == Dialect::Sqlite;
    let mut tokens: Vec<Token> = Vec::new();
    // MySQL의 실행 주석(`/*! … */`, `/*!80000 … */`) 안이다: 서버가 속을 실행하므로 속은 코드로 자른다.
    let mut exec = false;
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        let c = bytes[i];
        let next = bytes.get(i + 1).copied();
        let kind;
        if c.is_ascii_whitespace() {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            kind = Tok::Space;
        } else if c == b'-' && next == Some(b'-') && (!mysql || bytes.get(i + 2).is_none_or(|b| b.is_ascii_whitespace() || b.is_ascii_control())) {
            // MySQL의 `--` 주석은 뒤에 공백이 있어야 한다(`a--1`은 뺄셈이다).
            i = line_end(bytes, i);
            kind = Tok::Comment;
        } else if mysql && c == b'#' {
            i = line_end(bytes, i);
            kind = Tok::Comment;
        } else if mysql && c == b'/' && next == Some(b'*') && bytes.get(i + 2) == Some(&b'!') {
            // 여는 표시(`/*!`와 버전 숫자)와 닫는 표시(`*/`)만 주석으로 둔다.
            i += 3;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            exec = true;
            kind = Tok::Comment;
        } else if exec && c == b'*' && next == Some(b'/') {
            i += 2;
            exec = false;
            kind = Tok::Comment;
        } else if c == b'/' && next == Some(b'*') {
            i = source[i + 2..].find("*/").map_or(bytes.len(), |at| i + 2 + at + 2);
            kind = Tok::Comment;
        } else if c == b'\'' || (mysql && c == b'"') {
            i = quoted_end(bytes, i, c, mysql);
            kind = Tok::Text;
        } else if c == b'"' || ((mysql || sqlite) && c == b'`') {
            i = quoted_end(bytes, i, c, false);
            kind = Tok::Name;
        } else if sqlite && c == b'[' {
            // `[이름]`: 첫 `]`에서 끝난다(이름에 `]`를 넣을 수 없다).
            i = bytes[i..].iter().position(|&b| b == b']').map_or(bytes.len(), |at| i + at + 1);
            kind = Tok::Name;
        } else if c.is_ascii_digit() {
            i = number_end(bytes, i);
            kind = Tok::Number;
        } else if c == b'.' && next.is_some_and(|b| b.is_ascii_digit()) && !tokens.last().is_some_and(|t| matches!(t.kind, Tok::Word | Tok::Name | Tok::Number) || &source[t.start..t.end] == ")") {
            i = number_end(bytes, i + 1);
            kind = Tok::Number;
        } else if is_word_byte(c, dialect) || ((c == b':' || c == b'@') && next.is_some_and(|b| is_word_byte(b, dialect) || (c == b'@' && b == b'@'))) {
            i += 1;
            if c == b'@' && bytes.get(i) == Some(&b'@') {
                i += 1;
            }
            while i < bytes.len() && is_word_byte(bytes[i], dialect) {
                i += 1;
            }
            kind = if bytes.get(i) == Some(&b'\'') {
                // 문자열 앞에 붙는 글자: Oracle의 q'[…]', 국가 문자 N'…', MySQL의 X'…'·B'…'.
                let word = &source[start..i];
                if dialect == Dialect::Oracle && (word.eq_ignore_ascii_case("q") || word.eq_ignore_ascii_case("nq")) {
                    i = q_quoted_end(source, i);
                    Tok::Text
                } else if word.len() == 1 && (c | 0x20 == b'x' || (!sqlite && matches!(c | 0x20, b'n' | b'b'))) {
                    i = quoted_end(bytes, i, b'\'', mysql);
                    Tok::Text
                } else {
                    Tok::Word
                }
            } else {
                Tok::Word
            };
        } else {
            let rest = &source[i..];
            i += OPERATORS.iter().find(|op| rest.starts_with(**op)).map_or(1, |op| op.len());
            kind = Tok::Punct;
        }
        let end = i.min(bytes.len());
        tokens.push(Token { kind, start, end });
        i = end;
    }
    tokens
}

/// 글의 낱말들(대문자)과 그 낱말이 놓인 괄호 깊이. 주석·문자열·따옴표 이름·바인드 변수는 뺀다.
fn outline(text: &str, dialect: Dialect) -> Vec<(String, usize)> {
    let mut depth = 0usize;
    let mut words = Vec::new();
    for token in lex(text, dialect) {
        let part = &text[token.start..token.end];
        match token.kind {
            Tok::Punct if part == "(" => depth += 1,
            Tok::Punct if part == ")" => depth = depth.saturating_sub(1),
            Tok::Word if !part.starts_with([':', '@']) => words.push((part.to_ascii_uppercase(), depth)),
            _ => {}
        }
    }
    words
}

// ───────────────────────── 문장 나누기 ─────────────────────────

/// 그 자리 앞이 줄의 처음인지(앞에 공백만 있다).
fn starts_line(source: &str, at: usize) -> bool {
    source[..at].bytes().rev().take_while(|b| *b != b'\n').all(|b| b.is_ascii_whitespace())
}

/// 그 낱말이 줄에 혼자 있는지(Oracle에서 블록을 끝내는 `/`).
fn alone_on_line(source: &str, token: &Token) -> bool {
    starts_line(source, token.start) && source[token.end..].bytes().take_while(|b| *b != b'\n').all(|b| b.is_ascii_whitespace())
}

/// `offset` 뒤에서 시작하는 첫 낱말의 번호.
fn skip_to(tokens: &[Token], from: usize, offset: usize) -> usize {
    let mut i = from;
    while i < tokens.len() && tokens[i].start < offset {
        i += 1;
    }
    i
}

/// Oracle 문장의 모양: 어디서 끝나는지가 다르다.
#[derive(Clone, Copy, PartialEq)]
enum Shape {
    /// `;`에서 끝난다.
    Plain,
    /// PL/SQL: 본문의 BEGIN … END가 끝난 뒤의 `;`에서 끝난다. `needed`는 끝나야 하는 본문 수(머리의 PROCEDURE·FUNCTION은 세면서 더한다).
    Block { needed: usize },
    /// 줄에 혼자 있는 `/`에서만 끝난다(패키지, 타입).
    Slash,
    /// 그 줄에서 끝난다(SQL*Plus의 EXEC).
    Line,
    /// MySQL의 CREATE PROCEDURE·FUNCTION·TRIGGER·EVENT: 본문의 BEGIN … END 안에 있는 `;`에서는 끝나지 않는다.
    Routine,
    /// SQLite의 CREATE TRIGGER: `; END ;`에서 끝난다(sqlite3 명령줄이 쓰는 규칙과 같다).
    Trigger,
}

/// MySQL의 실행 주석을 여는 표시인지(`/*!`, `/*!80000`). 닫는 표시는 `*/`다.
fn opens_exec(part: &str, dialect: Dialect) -> bool {
    dialect == Dialect::MySql && part.starts_with("/*!") && !part.ends_with("*/")
}

/// MySQL: 본문에 `;`이 들 수 있는 문장인지. DELIMITER를 바꾸지 않고 적어도 본문의 문장이 따로 떨어지지 않게 한다
/// (떨어지면 커서가 놓인 `DELETE …`만 실행될 수 있다).
fn is_routine(source: &str, tokens: &[Token], first: usize) -> bool {
    let solid: Vec<&Token> = tokens[first..].iter().filter(|t| !matches!(t.kind, Tok::Space | Tok::Comment)).take(32).collect();
    let text = |t: &Token| &source[t.start..t.end];
    if solid.first().is_none_or(|t| t.kind != Tok::Word || !text(t).eq_ignore_ascii_case("CREATE")) {
        return false;
    }
    // 바로 앞의 낱말이 `=`·`@` 뒤의 값이었다(DEFINER = user@host, DEFINER = CURRENT_USER()).
    let mut value = false;
    let mut n = 1;
    while n < solid.len() {
        let t = solid[n];
        if t.kind != Tok::Word {
            if text(t) == "(" && value {
                // 값에 붙은 괄호는 건너뛴다.
                while n < solid.len() && text(solid[n]) != ")" {
                    n += 1;
                }
            } else if matches!(text(t), "(" | ";") {
                return false;
            }
            value = false;
            n += 1;
            continue;
        }
        let word = text(t).to_ascii_uppercase();
        value = matches!(text(solid[n - 1]), "=" | "@") || word.starts_with('@');
        n += 1;
        if value || matches!(word.as_str(), "OR" | "REPLACE" | "DEFINER" | "AGGREGATE" | "IF" | "NOT" | "EXISTS") {
            continue;
        }
        return matches!(word.as_str(), "PROCEDURE" | "FUNCTION" | "TRIGGER" | "EVENT");
    }
    false
}

/// SQLite: 본문에 `;`이 드는 문장(CREATE TRIGGER, 앞에 EXPLAIN이 붙은 것도)인지. 드라이버는 첫 문장만 돌리고 나머지를
/// 말없이 버리므로, 트리거가 중간에서 잘리거나 두 문장이 하나로 붙으면 안 된다.
fn is_trigger(source: &str, tokens: &[Token], first: usize) -> bool {
    let mut words = tokens[first..].iter().filter(|t| !matches!(t.kind, Tok::Space | Tok::Comment)).take(6).map(|t| source[t.start..t.end].to_ascii_uppercase());
    let mut word = words.next();
    if word.as_deref() == Some("EXPLAIN") {
        word = words.next();
        if word.as_deref() == Some("QUERY") {
            words.next();
            word = words.next();
        }
    }
    if word.as_deref() != Some("CREATE") {
        return false;
    }
    match words.next().as_deref() {
        Some("TEMP" | "TEMPORARY") => words.next().as_deref() == Some("TRIGGER"),
        word => word == Some("TRIGGER"),
    }
}

/// MySQL 프로시저 본문의 IF·LOOP·WHILE·REPEAT 문장을 여는 낱말인지. 같은 낱말의 함수(`IF(a, b, c)`, `REPEAT('x', 3)`)와
/// `DROP TABLE IF EXISTS t`의 IF는 아니다.
fn opens_compound(source: &str, tokens: &[Token], at: usize, word: &str) -> bool {
    let solid: Vec<&Token> = tokens[at + 1..].iter().filter(|t| !matches!(t.kind, Tok::Space | Tok::Comment)).take(3).collect();
    let after = |n: usize| solid.get(n).map_or("", |t| &source[t.start..t.end]);
    match word {
        "LOOP" | "WHILE" => true,
        "REPEAT" => after(0) != "(",
        "IF" if after(0) == "(" => {
            // 함수에는 인자가 셋이다: 괄호 바로 안의 쉼표를 센다.
            let (mut depth, mut commas) = (0usize, 0usize);
            for t in &tokens[at + 1..] {
                match &source[t.start..t.end] {
                    "(" => depth += 1,
                    ")" if depth <= 1 => break,
                    ")" => depth -= 1,
                    "," if depth == 1 => commas += 1,
                    ";" => break,
                    _ => {}
                }
            }
            commas < 2
        }
        "IF" => {
            let named = usize::from(after(0).eq_ignore_ascii_case("NOT"));
            !(after(named).eq_ignore_ascii_case("EXISTS") && after(named + 1) != "(")
        }
        _ => false,
    }
}

fn shape_of(source: &str, tokens: &[Token], first: usize) -> Shape {
    let head = &source[tokens[first].start..tokens[first].end];
    if head == "<<" {
        return Shape::Block { needed: 1 };
    }
    // 낱말로 시작하지 않으면 볼 것이 없다(뒤의 낱말을 찾아 글 끝까지 훑지 않는다).
    if tokens[first].kind != Tok::Word {
        return Shape::Plain;
    }
    let mut words = tokens[first..].iter().filter(|t| t.kind == Tok::Word).map(|t| source[t.start..t.end].to_ascii_uppercase());
    match words.next().as_deref() {
        Some("DECLARE" | "BEGIN") => Shape::Block { needed: 1 },
        Some("EXEC" | "EXECUTE") => Shape::Line,
        // WITH FUNCTION … 은 함수 본문에 `;`이 들어 있어 SQL*Plus처럼 `/`까지를 한 문장으로 본다.
        Some("WITH") => match words.next().as_deref() {
            Some("FUNCTION" | "PROCEDURE") => Shape::Slash,
            _ => Shape::Plain,
        },
        Some("CREATE") => {
            let what = words.find(|word| !matches!(word.as_str(), "OR" | "REPLACE" | "EDITIONABLE" | "NONEDITIONABLE" | "FORCE" | "NO" | "AND" | "RESOLVE" | "COMPILE"));
            match what.as_deref() {
                Some("PROCEDURE" | "FUNCTION") => Shape::Block { needed: 0 },
                Some("TRIGGER") => Shape::Block { needed: 1 },
                Some("PACKAGE" | "TYPE" | "LIBRARY" | "JAVA") => Shape::Slash,
                _ => Shape::Plain,
            }
        }
        _ => Shape::Plain,
    }
}

/// 서버로 보내지 않는 SQL*Plus 명령인지(스크립트의 맨 위에 흔히 있는 `SET SERVEROUTPUT ON` 같은 줄). 그 줄은 건너뛴다.
fn is_client_command(source: &str, tokens: &[Token], first: usize) -> bool {
    if tokens[first].kind != Tok::Word {
        return false;
    }
    let mut words = tokens[first..].iter().filter(|t| t.kind == Tok::Word).map(|t| source[t.start..t.end].to_ascii_uppercase());
    match words.next().as_deref() {
        Some("SET") => !matches!(words.next().as_deref(), Some("TRANSACTION" | "ROLE" | "CONSTRAINT" | "CONSTRAINTS")),
        Some("PROMPT" | "SPOOL" | "SHOW" | "WHENEVER" | "REM" | "REMARK") => true,
        _ => false,
    }
}

/// 글을 문장으로 나눈다. 빈 문장과 주석뿐인 곳은 건너뛴다.
///
/// - `;`에서 나눈다. 문자열·주석·따옴표 이름 안의 것은 세지 않는다.
/// - Oracle: PL/SQL 블록(DECLARE·BEGIN, CREATE PROCEDURE·FUNCTION·TRIGGER)은 본문이 끝난 뒤의 `;`까지가 한 문장이고
///   그 `;`도 글에 든다. 패키지·타입은 줄에 혼자 있는 `/`까지다. `/`만 있는 줄은 어느 문장이든 끝낸다.
///   `SET SERVEROUTPUT ON` 같은 SQL*Plus 명령 줄은 건너뛴다.
/// - MySQL: `DELIMITER //` 줄로 끝 표시를 바꿀 수 있다(프로시저를 만들 때).
/// - SQLite: CREATE TRIGGER는 본문을 닫는 `; END;`까지가 한 문장이다.
pub fn split(source: &str, dialect: Dialect) -> Vec<Statement> {
    let mut tokens = lex(source, dialect);
    let oracle = dialect == Dialect::Oracle;
    let mysql = dialect == Dialect::MySql;
    let text = |t: &Token| &source[t.start..t.end];
    let mut statements = Vec::new();
    let mut delimiter: Option<String> = None;
    let mut i = 0;
    while i < tokens.len() {
        let token = tokens[i];
        // 실행 주석을 여는 표시는 문장의 시작이다(`/*!40101 SET NAMES utf8mb4 */;`).
        if token.kind == Tok::Space || (token.kind == Tok::Comment && !opens_exec(text(&token), dialect)) {
            i += 1;
            continue;
        }
        // 문장 없이 놓인 끝 표시.
        match &delimiter {
            Some(mark) if source[token.start..].starts_with(mark.as_str()) => {
                i = skip_to(&tokens, i, token.start + mark.len());
                continue;
            }
            None if text(&token) == ";" => {
                i += 1;
                continue;
            }
            _ => {}
        }
        if oracle && text(&token) == "/" && alone_on_line(source, &token) {
            i += 1;
            continue;
        }
        if mysql && token.kind == Tok::Word && text(&token).eq_ignore_ascii_case("DELIMITER") && starts_line(source, token.start) {
            let end = line_end(source.as_bytes(), token.end);
            if let Some(given) = source[token.end..end].split_whitespace().next() {
                delimiter = (given != ";").then(|| given.to_string());
            }
            i = skip_to(&tokens, i, end);
            continue;
        }
        if oracle && starts_line(source, token.start) && is_client_command(source, &tokens, i) {
            let stop = line_end(source.as_bytes(), token.end);
            // 그 줄의 따옴표(`PROMPT Don't run`)나 주석 표시가 다음 줄까지 문자열·주석으로 잘렸으면, 다음 줄부터 다시 자른다
            // (그대로 두면 뒤의 문장이 문자열에 삼켜져 사라진다).
            let straddles = tokens[i..].iter().position(|t| t.end > stop).map(|at| i + at).filter(|&k| tokens[k].start < stop && matches!(tokens[k].kind, Tok::Text | Tok::Name | Tok::Comment));
            if let Some(cut) = straddles {
                tokens.truncate(cut);
                tokens.extend(lex(&source[stop..], dialect).into_iter().map(|t| Token { kind: t.kind, start: t.start + stop, end: t.end + stop }));
            }
            i = skip_to(&tokens, i, stop);
            continue;
        }

        let first = i;
        let shape = if oracle {
            shape_of(source, &tokens, first)
        } else if mysql && is_routine(source, &tokens, first) {
            Shape::Routine
        } else if dialect == Dialect::Sqlite && is_trigger(source, &tokens, first) {
            Shape::Trigger
        } else {
            Shape::Plain
        };
        let start = token.start;
        let mut end = token.start; // 문장에 든 마지막 낱말의 끝
        let mut next = tokens.len(); // 다음 문장을 찾기 시작할 낱말
        let mut stack: Vec<u8> = Vec::new();
        let (mut needed, mut bodies) = match shape {
            Shape::Block { needed } => (needed, 0usize),
            _ => (0, 0),
        };
        let mut depth = 0usize;
        // 선언부의 PROCEDURE·FUNCTION 머리를 지났고 아직 IS·AS를 만나지 않았다.
        let mut head = false;
        // MySQL: BEGIN 없이 적은 본문(`… FOR EACH ROW IF … END IF`)에서 아직 닫히지 않은 IF·LOOP·WHILE·REPEAT의 수.
        let mut compounds = 0usize;
        let mut j = first;
        while j < tokens.len() {
            let t = tokens[j];
            let part = text(&t);
            match t.kind {
                Tok::Space => {
                    if shape == Shape::Line && depth == 0 && part.contains('\n') {
                        next = j;
                        break;
                    }
                    j += 1;
                    continue;
                }
                Tok::Comment => {
                    // 실행 주석을 닫는 표시까지가 문장이다.
                    if part == "*/" {
                        end = t.end;
                    }
                    j += 1;
                    continue;
                }
                Tok::Text | Tok::Name => {
                    end = t.end;
                    j += 1;
                    continue;
                }
                _ => {}
            }
            // 끝 표시.
            if oracle && part == "/" && alone_on_line(source, &t) {
                next = j + 1;
                break;
            }
            if let Some(mark) = &delimiter {
                if source[t.start..].starts_with(mark.as_str()) {
                    next = skip_to(&tokens, j, t.start + mark.len());
                    break;
                }
                // `END$$`처럼 낱말에 붙여 쓴 끝 표시.
                if let Some(at) = part.find(mark.as_str()).filter(|_| t.kind == Tok::Word) {
                    end = t.start + at;
                    next = skip_to(&tokens, j, t.start + at + mark.len());
                    break;
                }
            } else if part == ";" {
                match shape {
                    Shape::Plain | Shape::Line => {
                        next = j + 1;
                        break;
                    }
                    Shape::Routine if stack.is_empty() && compounds == 0 => {
                        next = j + 1;
                        break;
                    }
                    Shape::Trigger => {
                        let mut back = tokens[first..j].iter().rev().filter(|t| !matches!(t.kind, Tok::Space | Tok::Comment)).map(&text);
                        if back.next().is_some_and(|word| word.eq_ignore_ascii_case("END")) && back.next() == Some(";") {
                            next = j + 1;
                            break;
                        }
                    }
                    // 본문 없는 선언(미리 선언한 것, 자바·C를 부르는 선언)은 끝나기를 기다릴 본문이 없다.
                    Shape::Block { .. } if stack.is_empty() && head && needed != usize::MAX => {
                        head = false;
                        needed = needed.saturating_sub(1);
                        if needed == 0 && bodies == 0 {
                            end = t.end;
                            next = j + 1;
                            break;
                        }
                    }
                    Shape::Block { .. } if stack.is_empty() && needed > 0 && bodies >= needed => {
                        end = t.end;
                        next = j + 1;
                        break;
                    }
                    _ => {}
                }
            }
            match part {
                "(" => depth += 1,
                ")" => depth = depth.saturating_sub(1),
                _ => {}
            }
            if matches!(shape, Shape::Block { .. }) && t.kind == Tok::Word {
                match part.to_ascii_uppercase().as_str() {
                    "BEGIN" => stack.push(b'B'),
                    "CASE" => stack.push(b'C'),
                    "IF" => stack.push(b'I'),
                    "LOOP" => stack.push(b'L'),
                    "END" => {
                        // END IF · END LOOP · END CASE의 뒤 낱말은 여는 낱말이 아니다.
                        let after = tokens[j + 1..].iter().position(|t| !matches!(t.kind, Tok::Space | Tok::Comment)).map(|at| j + 1 + at);
                        if let Some(k) = after.filter(|k| tokens[*k].kind == Tok::Word && matches!(text(&tokens[*k]).to_ascii_uppercase().as_str(), "IF" | "LOOP" | "CASE")) {
                            j = k;
                        }
                        if stack.pop() == Some(b'B') && stack.is_empty() {
                            bodies += 1;
                        }
                    }
                    // 선언부에 든 프로시저·함수는 저마다 본문(BEGIN … END)이 있다.
                    "PROCEDURE" | "FUNCTION" if stack.is_empty() && needed != usize::MAX => {
                        needed += 1;
                        head = true;
                    }
                    "IS" | "AS" if stack.is_empty() && head => {
                        // 뒤가 LANGUAGE·EXTERNAL이면 PL/SQL 본문이 없다: 그 선언의 `;`에서 센 것을 되돌린다.
                        let after = tokens[j + 1..].iter().find(|t| !matches!(t.kind, Tok::Space | Tok::Comment)).map(|t| text(t).to_ascii_uppercase());
                        if !matches!(after.as_deref(), Some("LANGUAGE" | "EXTERNAL")) {
                            head = false;
                        }
                    }
                    // 복합 트리거는 구역마다 본문이 있어 세지 않고 `/`까지로 본다.
                    "COMPOUND" if stack.is_empty() && bodies == 0 => needed = usize::MAX,
                    _ => {}
                }
            }
            if shape == Shape::Routine && t.kind == Tok::Word {
                let solid = |t: &&Token| !matches!(t.kind, Tok::Space | Tok::Comment);
                // 라벨에 붙여 쓴 낱말(`main:BEGIN`)은 바인드 변수처럼 잘려 온다. 프로시저 본문에는 바인드 변수가 없다.
                let before = tokens[..j].iter().rev().find(solid).map_or("", text).trim_start_matches(':');
                let after = tokens[j + 1..].iter().position(|t| solid(&t)).map(|at| j + 1 + at);
                // 점으로 이은 이름(`ev.end`, `t.case`)은 낱말이 아니다.
                let dotted = before == "." || after.is_some_and(|k| text(&tokens[k]) == ".");
                match part.trim_start_matches(':').to_ascii_uppercase().as_str() {
                    _ if dotted => {}
                    "BEGIN" => stack.push(b'B'),
                    "CASE" => stack.push(b'C'),
                    word @ ("IF" | "LOOP" | "WHILE" | "REPEAT") if stack.is_empty() && opens_compound(source, &tokens, j, word) => compounds += 1,
                    "END" => {
                        let follower = after.filter(|k| tokens[*k].kind == Tok::Word).map(|k| (k, text(&tokens[k]).to_ascii_uppercase()));
                        let in_case = stack.last() == Some(&b'C');
                        // 블록을 닫는 END는 문장의 처음에 온다(앞이 `;`이거나 BEGIN). 다른 자리의 end는 열 이름이다
                        // (`SELECT end FROM t`). CASE 안에서는 어느 자리에서든 CASE를 닫는다.
                        let leads = before == ";" || before.eq_ignore_ascii_case("BEGIN");
                        match follower {
                            // BEGIN 밖에서 연 것을 닫는다(`UNTIL … END REPEAT`의 END는 문장의 처음이 아니다).
                            Some((k, word)) if stack.is_empty() && compounds > 0 && matches!(word.as_str(), "IF" | "LOOP" | "WHILE" | "REPEAT") => {
                                j = k;
                                compounds -= 1;
                            }
                            // END IF · END LOOP · END WHILE · END REPEAT는 세지 않은 것을 닫는다.
                            Some((k, word)) if leads && matches!(word.as_str(), "IF" | "LOOP" | "WHILE" | "REPEAT") => j = k,
                            Some((k, word)) if leads && in_case && word == "CASE" => {
                                j = k;
                                stack.pop();
                            }
                            _ if leads || in_case => {
                                stack.pop();
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            end = tokens[j].end;
            j += 1;
        }
        i = next.max(first + 1);
        // WITH FUNCTION … 의 끝은 SQL 문장이다: 끝의 `;`은 서버에 보내지 않는다(PL/SQL이 아니라서 받지 않는다).
        if shape == Shape::Slash && end > start && text(&tokens[first]).eq_ignore_ascii_case("WITH") {
            end = start + source[start..end].trim_end_matches(|c: char| c == ';' || c.is_whitespace()).len();
        }
        if end > start {
            let body = &source[start..end];
            statements.push(Statement { start, end, text: body.to_string(), kind: classify(body, dialect) });
        }
    }
    statements
}

/// 조회 안에서 실제로 하는 일을 정하는 낱말(WITH … 뒤의 SELECT·UPDATE 등). 괄호 밖의 것만 본다.
fn main_verb(words: &[(String, usize)]) -> Option<&str> {
    words.iter().filter(|(_, depth)| *depth == 0).map(|(word, _)| word.as_str()).find(|word| matches!(*word, "SELECT" | "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "REPLACE"))
}

fn classify(text: &str, dialect: Dialect) -> Kind {
    let oracle = dialect == Dialect::Oracle;
    if oracle && text.trim_start().starts_with("<<") {
        return Kind::Block;
    }
    let words = outline(text, dialect);
    if dialect == Dialect::Sqlite {
        return classify_sqlite(text, &words);
    }
    let word = |at: usize| words.get(at).map_or("", |(word, _)| word.as_str());
    match word(0) {
        "SELECT" | "VALUES" => Kind::Query,
        "TABLE" | "SHOW" if !oracle => Kind::Query,
        "WITH" => match main_verb(&words) {
            Some("SELECT") | None => Kind::Query,
            Some(_) => Kind::Dml,
        },
        // MySQL의 EXPLAIN ANALYZE는 문장을 실제로 실행한다. DESCRIBE·DESC는 EXPLAIN과 같은 낱말이다.
        "EXPLAIN" | "DESCRIBE" | "DESC" if !oracle => match (word(1), main_verb(&words)) {
            ("ANALYZE", Some("INSERT" | "UPDATE" | "DELETE" | "REPLACE")) => Kind::Dml,
            _ => Kind::Query,
        },
        "INSERT" | "UPDATE" | "DELETE" | "MERGE" => Kind::Dml,
        "REPLACE" | "LOAD" if !oracle => Kind::Dml,
        "ALTER" => match word(1) {
            "SESSION" => Kind::Session,
            "SYSTEM" => Kind::Other,
            _ => Kind::Ddl,
        },
        "CREATE" | "DROP" | "TRUNCATE" | "RENAME" | "GRANT" | "REVOKE" | "COMMENT" | "ANALYZE" | "PURGE" | "FLASHBACK" | "AUDIT" | "NOAUDIT" | "ASSOCIATE" | "DISASSOCIATE" => Kind::Ddl,
        "OPTIMIZE" | "REPAIR" if !oracle => Kind::Ddl,
        "COMMIT" => Kind::Commit,
        // ROLLBACK TO SAVEPOINT는 트랜잭션을 끝내지 않는다.
        "ROLLBACK" if words.iter().any(|(word, _)| word == "TO") => Kind::Other,
        "ROLLBACK" => Kind::Rollback,
        "DECLARE" | "BEGIN" if oracle => Kind::Block,
        "CALL" => Kind::Call,
        "EXEC" | "EXECUTE" if oracle => Kind::Call,
        "SET" => Kind::Session,
        "USE" if !oracle => Kind::Session,
        _ => Kind::Other,
    }
}

/// 값을 바꾸지 않고 읽기만 하는 PRAGMA(괄호 안의 것은 대상의 이름이다).
const SQLITE_READING_PRAGMAS: &[&str] = &[
    "COLLATION_LIST", "COMPILE_OPTIONS", "DATABASE_LIST", "DATA_VERSION", "FOREIGN_KEY_CHECK", "FOREIGN_KEY_LIST", "FREELIST_COUNT", "FUNCTION_LIST", "INDEX_INFO", "INDEX_LIST", "INDEX_XINFO",
    "INTEGRITY_CHECK", "MODULE_LIST", "PAGE_COUNT", "PRAGMA_LIST", "QUICK_CHECK", "TABLE_INFO", "TABLE_LIST", "TABLE_XINFO",
];

/// 값을 주지 않아도 일을 하는 PRAGMA.
const SQLITE_ACTING_PRAGMAS: &[&str] = &["INCREMENTAL_VACUUM", "OPTIMIZE", "SHRINK_MEMORY", "WAL_CHECKPOINT"];

/// 값이 DB 파일에 적히고 트랜잭션을 따르는 PRAGMA(커밋하기 전이면 롤백된다).
const SQLITE_STORED_PRAGMAS: &[&str] = &["APPLICATION_ID", "USER_VERSION"];

/// PRAGMA의 이름(대문자)과, 뒤에 값이나 대상을 적었는지. `PRAGMA main.table_info(t)`에서 점 앞은 스키마다.
fn sqlite_pragma(text: &str) -> (String, bool) {
    let solid: Vec<Token> = lex(text, Dialect::Sqlite).into_iter().filter(|t| !matches!(t.kind, Tok::Space | Tok::Comment)).collect();
    let part = |at: usize| solid.get(at).map_or("", |t| &text[t.start..t.end]);
    let at = if part(2) == "." { 3 } else { 1 };
    (part(at).to_ascii_uppercase(), !part(at + 1).is_empty())
}

fn classify_sqlite(text: &str, words: &[(String, usize)]) -> Kind {
    let word = |at: usize| words.get(at).map_or("", |(word, _)| word.as_str());
    match word(0) {
        // SQLite의 EXPLAIN은 문장을 돌리지 않고 계획만 보인다.
        "SELECT" | "VALUES" | "EXPLAIN" => Kind::Query,
        "WITH" => match main_verb(words) {
            Some("SELECT") | None => Kind::Query,
            Some(_) => Kind::Dml,
        },
        "INSERT" | "UPDATE" | "DELETE" | "REPLACE" => Kind::Dml,
        "CREATE" | "ALTER" | "DROP" | "REINDEX" | "ANALYZE" => Kind::Ddl,
        "PRAGMA" => {
            // 값을 주지 않으면(`PRAGMA user_version`) 지금 값을 읽는다.
            let (name, given) = sqlite_pragma(text);
            let reads = SQLITE_READING_PRAGMAS.contains(&name.as_str()) || (!given && !SQLITE_ACTING_PRAGMAS.contains(&name.as_str()));
            if reads {
                Kind::Query
            } else {
                Kind::Session
            }
        }
        "ATTACH" | "DETACH" => Kind::Session,
        "COMMIT" | "END" => Kind::Commit,
        "ROLLBACK" if words.iter().any(|(word, _)| word == "TO") => Kind::Other,
        "ROLLBACK" => Kind::Rollback,
        _ => Kind::Other,
    }
}

/// 커서(`offset`, 바이트 자리)가 놓인 문장의 번호. 문장 사이에 있으면 같은 줄의 앞 문장, 아니면 뒤 문장이다.
pub fn statement_at(statements: &[Statement], source: &str, offset: usize) -> Option<usize> {
    let offset = offset.min(source.len());
    if let Some(at) = statements.iter().position(|s| s.start <= offset && offset <= s.end) {
        return Some(at);
    }
    let before = statements.iter().rposition(|s| s.end < offset);
    let after = statements.iter().position(|s| s.start > offset);
    match (before, after) {
        (Some(before), _) if !source.as_bytes()[statements[before].end..offset].contains(&b'\n') => Some(before),
        (_, Some(after)) => Some(after),
        (before, None) => before,
    }
}

impl Statement {
    fn words(&self, dialect: Dialect) -> Vec<(String, usize)> {
        outline(&self.text, dialect)
    }

    /// 문장의 첫 낱말(대문자). 없으면 빈 글.
    pub fn first_word(&self, dialect: Dialect) -> String {
        self.words(dialect).into_iter().next().map(|(word, _)| word).unwrap_or_default()
    }

    /// 실행하기 전에 한 번 더 물어야 하면 그 까닭. PL/SQL 블록 안은 보지 않는다.
    pub fn risk(&self, dialect: Dialect) -> Option<Risk> {
        let words = self.words(dialect);
        let first = words.first().map_or("", |(word, _)| word.as_str());
        match self.kind {
            Kind::Ddl if matches!(first, "DROP" | "PURGE") => Some(Risk::Drop),
            Kind::Ddl if first == "TRUNCATE" => Some(Risk::Truncate),
            // ALTER TABLE … DROP COLUMN·PARTITION, TRUNCATE PARTITION도 데이터를 지운다.
            Kind::Ddl if first == "ALTER" => {
                let top = |name: &str| words.iter().any(|(word, depth)| *depth == 0 && word == name);
                if top("TRUNCATE") {
                    Some(Risk::Truncate)
                } else if top("DROP") {
                    Some(Risk::Drop)
                } else {
                    None
                }
            }
            Kind::Dml => {
                let verb = main_verb(&words)?;
                let filtered = words.iter().any(|(word, depth)| *depth == 0 && word == "WHERE");
                (matches!(verb, "UPDATE" | "DELETE") && !filtered).then_some(Risk::NoWhere)
            }
            _ => None,
        }
    }

    /// 줄을 잠그는 조회인지(SELECT … FOR UPDATE). 커밋이나 롤백을 할 때까지 잠금이 남는다.
    pub fn locks(&self, dialect: Dialect) -> bool {
        if self.kind != Kind::Query || dialect == Dialect::Sqlite {
            return false;
        }
        // 괄호 안도 본다: MySQL은 부속 조회에도 FOR UPDATE를 쓸 수 있다.
        let words: Vec<String> = self.words(dialect).into_iter().map(|(word, _)| word).collect();
        words.windows(2).any(|pair| pair[0] == "FOR" && matches!(pair[1].as_str(), "UPDATE" | "SHARE")) || words.windows(3).any(|three| three[0] == "LOCK" && three[1] == "IN" && three[2] == "SHARE")
    }

    /// 읽기 전용 접속에서 돌려도 되는 문장인지: 조회와, 데이터를 바꾸지 않는 접속 설정·트랜잭션 문장.
    /// 글의 앞쪽만 보고 가리므로, 안에서 데이터를 바꾸는 함수를 부르는 조회까지 막지는 못한다.
    pub fn read_only_ok(&self, dialect: Dialect) -> bool {
        let words = self.words(dialect);
        let first = words.first().map_or("", |(word, _)| word.as_str());
        let second = words.get(1).map_or("", |(word, _)| word.as_str());
        let has = |name: &str| words.iter().any(|(word, _)| word == name);
        let lower = self.text.to_ascii_lowercase();
        if dialect == Dialect::Sqlite {
            // 파일을 읽기 전용으로 열어 두므로(ATTACH로 붙이는 파일도) 쓰는 것은 SQLite가 막는다. 여기서는 종류만 본다.
            return matches!(self.kind, Kind::Query | Kind::Session | Kind::Commit | Kind::Rollback) || matches!(first, "BEGIN" | "SAVEPOINT" | "RELEASE" | "ROLLBACK");
        }
        // 읽기 전용 접속은 서버에도 "읽기 전용 트랜잭션"을 걸어 둔다. 그것을 푸는 문장은 막는다
        // (SET TRANSACTION READ WRITE, START TRANSACTION READ WRITE, SET transaction_read_only = 0).
        let unlocks = (has("READ") && has("WRITE")) || lower.contains("read_only");
        match self.kind {
            // MySQL의 SELECT … INTO OUTFILE은 서버에 파일을 쓴다.
            Kind::Query => !self.locks(dialect) && !has("OUTFILE") && !has("DUMPFILE"),
            Kind::Commit | Kind::Rollback => true,
            Kind::Session if unlocks => false,
            Kind::Session => match dialect {
                Dialect::Oracle => true,
                // 서버 전체의 설정과 비밀번호, 계정에 남는 설정(SET DEFAULT ROLE)은 바꾸지 못하게 한다.
                Dialect::Sqlite => true,
                Dialect::MySql => first == "USE" || !(has("GLOBAL") || has("PERSIST") || has("PERSIST_ONLY") || has("PASSWORD") || (has("DEFAULT") && has("ROLE")) || lower.contains("@@global") || lower.contains("@@persist")),
            },
            Kind::Other => matches!(first, "SAVEPOINT" | "RELEASE" | "ROLLBACK") || (dialect == Dialect::MySql && !unlocks && (first == "BEGIN" || (first == "START" && second == "TRANSACTION"))),
            _ => false,
        }
    }

    /// 성공하면 하던 트랜잭션이 끝나는 문장인지(커밋·롤백, 그리고 스스로 커밋하는 DDL 등).
    pub fn ends_transaction(&self, dialect: Dialect) -> bool {
        match self.kind {
            // SQLite는 DDL도 트랜잭션 안에서 돈다(롤백하면 되돌아간다).
            Kind::Ddl => dialect != Dialect::Sqlite,
            Kind::Commit | Kind::Rollback => true,
            Kind::Other if dialect == Dialect::MySql => {
                let words = self.words(dialect);
                let word = |at: usize| words.get(at).map_or("", |(word, _)| word.as_str());
                // UNLOCK TABLES는 LOCK TABLES로 잠근 동안에만 커밋한다: 끝난 것으로 보지 않는다(남았다고 보는 쪽이 안전하다).
                match word(0) {
                    "BEGIN" => true,
                    "START" => word(1) == "TRANSACTION",
                    "LOCK" => matches!(word(1), "TABLES" | "TABLE"),
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// 내장 함수가 아닌 함수(사용자가 만든 저장 함수일 수 있다)를 부르는지: 이름 바로 뒤에 `(`가 오고, 그 이름이
    /// 예약어도 아는 내장 함수도 아니며, 테이블·색인 이름이 오는 자리(`INTO t(a)`)도 아닌 것.
    fn calls_unknown_function(&self, dialect: Dialect) -> bool {
        let tokens: Vec<Token> = lex(&self.text, dialect).into_iter().filter(|t| !matches!(t.kind, Tok::Space | Tok::Comment)).collect();
        let mut previous = String::new();
        for (at, token) in tokens.iter().enumerate() {
            let part = &self.text[token.start..token.end];
            let word = part.to_ascii_uppercase();
            let called = matches!(token.kind, Tok::Word | Tok::Name)
                && !part.starts_with([':', '@'])
                && tokens.get(at + 1).is_some_and(|next| matches!(next.kind, Tok::Punct) && &self.text[next.start..next.end] == "(");
            if called && (matches!(token.kind, Tok::Name) || (!upper_ok(&word, dialect) && !is_function(&word, dialect))) && !NAMED_AFTER.contains(&previous.as_str()) {
                return true;
            }
            if matches!(token.kind, Tok::Word) {
                previous = word;
            }
        }
        false
    }

    /// 성공하면 커밋하지 않은 변경(이나 잠금)이 남을 수 있는 문장인지. 모르는 것은 남는 쪽으로 본다.
    /// MySQL에서 사용자 함수를 부르는 조회·SET(`SELECT add_order(1)`, `SET @x = f()`)은 함수 안에서 데이터를 바꿀 수 있다:
    /// 변경이 없는 줄 알고 넘어가면 다음에 접속을 돌려줄 때 롤백되어 사라진다.
    pub fn opens_transaction(&self, dialect: Dialect) -> bool {
        if dialect == Dialect::Sqlite {
            return self.needs_begin();
        }
        match self.kind {
            Kind::Dml | Kind::Block | Kind::Call => true,
            Kind::Query => self.locks(dialect) || (dialect == Dialect::MySql && self.calls_unknown_function(dialect)),
            Kind::Session => dialect == Dialect::MySql && self.calls_unknown_function(dialect),
            Kind::Other => {
                let words = self.words(dialect);
                let first = words.first().map_or("", |(word, _)| word.as_str());
                match dialect {
                    Dialect::Oracle => matches!(first, "LOCK" | "EXPLAIN"),
                    Dialect::MySql => matches!(first, "EXECUTE" | "DO" | "HANDLER" | "XA"),
                    Dialect::Sqlite => false,
                }
            }
            _ => false,
        }
    }

    /// SQLite: 트랜잭션 안에서 돌려야 하는 문장인지(자동 커밋을 끈 것처럼 앱이 먼저 BEGIN을 보낸다). 조회는 트랜잭션 없이
    /// 돌려 파일의 잠금을 바로 놓고, VACUUM·DETACH와 접속에만 적용되는 PRAGMA는 트랜잭션 안에서 돌지 않거나 아무 일도 하지
    /// 않으므로 뺀다. 파일에 적히는 PRAGMA(`user_version = 5`)는 다른 변경과 같이 커밋을 기다린다.
    pub fn needs_begin(&self) -> bool {
        match self.kind {
            Kind::Dml | Kind::Ddl => true,
            Kind::Other => self.first_word(Dialect::Sqlite) == "SAVEPOINT",
            Kind::Session if self.first_word(Dialect::Sqlite) == "PRAGMA" => SQLITE_STORED_PRAGMAS.contains(&sqlite_pragma(&self.text).0.as_str()),
            _ => false,
        }
    }

    /// 값을 주지 않은 자리(`?`, `:id`, `@id`, `$id`)가 있으면 그 글. SQLite는 비어 있는 자리를 오류 없이 NULL로 본다:
    /// `WHERE id = :id`가 말없이 0줄이 되므로 앱이 돌리기 전에 막는다. 다른 DB는 서버나 드라이버가 알려 준다.
    pub fn unbound(&self, dialect: Dialect) -> Option<String> {
        if dialect != Dialect::Sqlite {
            return None;
        }
        let tokens = lex(&self.text, dialect);
        let text = |t: &Token| &self.text[t.start..t.end];
        let at = tokens.iter().position(|t| match t.kind {
            Tok::Word => text(t).starts_with([':', '@', '$']),
            Tok::Punct => text(t) == "?",
            _ => false,
        })?;
        // `?1`은 물음표와 숫자로 잘려 있다.
        let number = tokens.get(at + 1).filter(|t| t.kind == Tok::Number && text(&tokens[at]) == "?").map_or("", text);
        Some(format!("{}{number}", text(&tokens[at])))
    }
}

// ───────────────────────── 자리 바꾸기 ─────────────────────────

/// 화면의 글자 자리(UTF-16 단위)를 바이트 자리로 바꾼다. 글보다 크면 글의 끝이다.
pub fn utf16_to_byte(source: &str, units: usize) -> usize {
    let mut seen = 0;
    for (at, c) in source.char_indices() {
        if seen >= units {
            return at;
        }
        seen += c.len_utf16();
    }
    source.len()
}

/// 바이트 자리를 화면의 글자 자리(UTF-16 단위)로 바꾼다.
pub fn byte_to_utf16(source: &str, byte: usize) -> usize {
    let mut byte = byte.min(source.len());
    while !source.is_char_boundary(byte) {
        byte -= 1;
    }
    source[..byte].encode_utf16().count()
}

/// 앞에서부터 차례로 나오는 바이트 자리들을 화면의 글자 자리(UTF-16)와 줄 번호로 바꾼다. 문장이 많은 글에서 자리마다
/// `byte_to_utf16`로 글의 처음부터 다시 세면 걸리는 시간이 문장 수의 제곱으로 는다: 앞 자리에서 이어서 센다.
pub struct Places<'a> {
    source: &'a str,
    byte: usize,
    units: usize,
    line: usize,
}

impl<'a> Places<'a> {
    pub fn new(source: &'a str) -> Places<'a> {
        Places { source, byte: 0, units: 0, line: 1 }
    }

    /// 그 자리의 글자 자리와 줄 번호(1부터). 앞 자리보다 앞이면 처음부터 다시 센다.
    pub fn at(&mut self, byte: usize) -> (usize, usize) {
        let mut byte = byte.min(self.source.len());
        while !self.source.is_char_boundary(byte) {
            byte -= 1;
        }
        if byte < self.byte {
            *self = Places::new(self.source);
        }
        let passed = &self.source[self.byte..byte];
        self.units += passed.encode_utf16().count();
        self.line += passed.bytes().filter(|b| *b == b'\n').count();
        self.byte = byte;
        (self.units, self.line)
    }
}

// ───────────────────────── 예약어와 이름 ─────────────────────────

/// 두 DB에 모두 있는 낱말.
const COMMON: &[&str] = &[
    "ADD", "ALL", "ALTER", "AND", "ANY", "AS", "ASC", "BEGIN", "BETWEEN", "BY", "CALL", "CASCADE", "CASE", "CHECK", "COLUMN", "COMMIT", "CONSTRAINT", "CREATE", "CROSS", "CURRENT", "DECLARE",
    "DEFAULT", "DELETE", "DESC", "DISTINCT", "DROP", "ELSE", "END", "ESCAPE", "EXCEPT", "EXISTS", "FALSE", "FETCH", "FIRST", "FOR", "FOREIGN", "FROM", "FULL", "FUNCTION", "GRANT", "GROUP", "HAVING",
    "IF", "IN", "INDEX", "INNER", "INSERT", "INTERSECT", "INTO", "IS", "JOIN", "KEY", "LEFT", "LIKE", "LOOP", "NATURAL", "NEXT", "NOT", "NULL", "OF", "OFFSET", "ON", "ONLY", "OR", "ORDER", "OUTER",
    "OVER", "PARTITION", "PRIMARY", "PROCEDURE", "RECURSIVE", "REFERENCES", "RENAME", "REPLACE", "RETURN", "REVOKE", "RIGHT", "ROLLBACK", "ROW", "ROWS", "SAVEPOINT", "SELECT", "SET", "TABLE",
    "TEMPORARY", "THEN", "TO", "TRIGGER", "TRUE", "TRUNCATE", "UNION", "UNIQUE", "UPDATE", "USING", "VALUES", "VIEW", "WHEN", "WHERE", "WHILE", "WITH",
];

/// Oracle에만 있는 낱말.
const ORACLE_ONLY: &[&str] = &[
    "BLOB", "BODY", "BULK", "CHAR", "CLOB", "COLLECT", "COMMENT", "CONNECT", "CONSTANT", "CURSOR", "DATE", "DUAL", "ELSIF", "EXCEPTION", "EXCLUSIVE", "EXECUTE", "EXIT", "FLASHBACK", "FOLLOWING",
    "FORALL", "FORCE", "GLOBAL", "IMMEDIATE", "INTEGER", "KEEP", "LAST", "LEVEL", "LOCK", "LOCKED", "MATCHED", "MATERIALIZED", "MERGE", "MINUS", "MODE", "NOCOPY", "NOCYCLE", "NOWAIT", "NULLS",
    "NUMBER", "NVARCHAR2", "OTHERS", "OUT", "PACKAGE", "PIVOT", "PRAGMA", "PRECEDING", "PRIOR", "PURGE", "RAISE", "RANGE", "RECORD", "RETURNING", "ROWID", "ROWNUM", "ROWTYPE", "SEQUENCE", "SESSION",
    "SHARE", "SIBLINGS", "SKIP", "START", "SYNONYM", "SYSDATE", "SYSTEM", "SYSTIMESTAMP", "TIMESTAMP", "TYPE", "UNBOUNDED", "UNPIVOT", "USER", "VARCHAR2", "WAIT", "WITHIN",
];

/// MySQL의 예약어(따옴표 없이는 이름으로 쓸 수 없는 낱말) 가운데 `COMMON`에 없는 것.
const MYSQL_RESERVED: &[&str] = &[
    "ANALYZE", "BIGINT", "BINARY", "BLOB", "BOTH", "CHANGE", "CHAR", "CHARACTER", "COLLATE", "CONVERT", "CURRENT_DATE", "CURRENT_TIME", "CURRENT_TIMESTAMP", "CURRENT_USER", "DATABASE", "DATABASES",
    "DECIMAL", "DESCRIBE", "DISTINCTROW", "DIV", "DOUBLE", "DUAL", "EACH", "ELSEIF", "EXPLAIN", "FLOAT", "FORCE", "FULLTEXT", "GENERATED", "GROUPS", "HIGH_PRIORITY", "IGNORE", "INFILE", "INOUT",
    "INT", "INTEGER", "INTERVAL", "KEYS", "KILL", "LATERAL", "LEADING", "LIMIT", "LOAD", "LOCK", "LONGBLOB", "LONGTEXT", "LOW_PRIORITY", "MATCH", "MEDIUMINT", "MEDIUMTEXT", "MOD", "NUMERIC",
    "OPTIMIZE", "OPTION", "OUT", "OUTFILE", "PURGE", "RANGE", "READ", "REGEXP", "RELEASE", "REPEAT", "REQUIRE", "RESTRICT", "RLIKE", "SCHEMA", "SCHEMAS", "SHOW", "SMALLINT", "SPATIAL",
    "STRAIGHT_JOIN", "TINYINT", "TRAILING", "UNLOCK", "UNSIGNED", "USAGE", "USE", "VARBINARY", "VARCHAR", "VIRTUAL", "WINDOW", "WRITE", "XOR", "ZEROFILL",
    // 아래도 5.7부터 예약어다(프로시저 본문, 시간 단위, 옛 자료형 이름 등).
    "BEFORE", "CONDITION", "CONTINUE", "CURSOR", "DAY_HOUR", "DAY_MICROSECOND", "DAY_MINUTE", "DAY_SECOND", "DEC", "DELAYED", "DETERMINISTIC", "ENCLOSED", "ESCAPED", "EXIT", "HOUR_MICROSECOND",
    "HOUR_MINUTE", "HOUR_SECOND", "ITERATE", "LEAVE", "LINES", "LOCALTIME", "LOCALTIMESTAMP", "MAXVALUE", "MEDIUMBLOB", "MINUTE_MICROSECOND", "MINUTE_SECOND", "MODIFIES", "OPTIONALLY", "PRECISION",
    "READS", "REAL", "RESIGNAL", "SECOND_MICROSECOND", "SEPARATOR", "SIGNAL", "SQL", "SQLEXCEPTION", "SQLSTATE", "SQLWARNING", "SQL_BIG_RESULT", "SQL_CALC_FOUND_ROWS", "SQL_SMALL_RESULT", "STARTING",
    "STORED", "TERMINATED", "TINYBLOB", "TINYTEXT", "UNDO", "UTC_DATE", "UTC_TIME", "UTC_TIMESTAMP", "VARCHARACTER", "VARYING", "YEAR_MONTH",
];

/// MySQL에서 예약어는 아니지만 강조해 보이는 낱말(이름으로도 쓸 수 있어 포맷이 대문자로 바꾸지는 않는다).
const MYSQL_EXTRA: &[&str] = &[
    "AUTO_INCREMENT", "BOOLEAN", "CHARSET", "COMMENT", "DATE", "DATETIME", "DELIMITER", "DUPLICATE", "ENGINE", "ENUM", "FOLLOWING", "JSON", "LAST", "LOCKED", "MODE", "NOWAIT", "NULLS", "PRECEDING",
    "SHARE", "SKIP", "SOME", "TEXT", "TIME", "TIMESTAMP", "TRANSACTION", "UNBOUNDED", "YEAR",
];

/// MySQL에서 `COMMON`의 낱말 가운데 예약어가 아닌 것(이름으로 쓸 수 있다. 테이블 이름은 서버에 따라 대소문자를 가리므로
/// 포맷이 대문자로 바꾸면 안 된다).
const MYSQL_NOT_RESERVED: &[&str] = &["ANY", "BEGIN", "CASCADE", "COMMIT", "CURRENT", "END", "ESCAPE", "FIRST", "FULL", "NEXT", "OFFSET", "ONLY", "ROLLBACK", "SAVEPOINT", "TEMPORARY", "TRUNCATE", "VIEW"];

/// MySQL 8.0에서야 예약어가 된 낱말. 옛 서버에서는 테이블 이름이나 별칭일 수 있어, 포맷은 예약어로 쓴 자리에서만 대문자로 바꾼다.
const MYSQL_SOFT: &[&str] = &["EXCEPT", "FUNCTION", "GROUPS", "INTERSECT", "LATERAL", "OF", "OVER", "RECURSIVE", "ROW", "ROWS", "WINDOW"];

/// SQLite에서 따옴표 없이는 이름으로 쓸 수 없는 낱말과, 이름으로 쓰는 일이 없다시피 한 낱말: 포맷이 늘 대문자로 쓴다.
const SQLITE_RESERVED: &[&str] = &[
    "ADD", "ALL", "ALTER", "AND", "AS", "AUTOINCREMENT", "BETWEEN", "CASE", "CHECK", "COLLATE", "COMMIT", "CONSTRAINT", "CREATE", "CURRENT_DATE", "CURRENT_TIME", "CURRENT_TIMESTAMP", "DEFAULT",
    "DEFERRABLE", "DELETE", "DISTINCT", "DROP", "ELSE", "ESCAPE", "EXCEPT", "EXISTS", "FALSE", "FOREIGN", "FROM", "GLOB", "GROUP", "HAVING", "IN", "INDEX", "INSERT", "INTERSECT", "INTO", "IS", "ISNULL",
    "JOIN", "LIKE", "LIMIT", "NOT", "NOTHING", "NOTNULL", "NULL", "ON", "OR", "ORDER", "PRIMARY", "REFERENCES", "RETURNING", "SELECT", "SET", "TABLE", "THEN", "TRANSACTION", "TRUE", "UNION", "UNIQUE",
    "UPDATE", "USING", "VALUES", "WHEN", "WHERE", "WITH",
];

/// SQLite에서 이름으로도 쓸 수 있는 낱말(`desc`, `key`, `end`라는 열이 흔하다): 강조해 보이되, 포맷은 예약어로 쓴 자리에서만
/// 대문자로 바꾼다(`sqlite_word`).
const SQLITE_SOFT: &[&str] = &[
    "ABORT", "ACTION", "AFTER", "ALWAYS", "ANALYZE", "ASC", "ATTACH", "BEFORE", "BEGIN", "BY", "CASCADE", "CAST", "COLUMN", "CONFLICT", "CROSS", "CURRENT", "DATABASE", "DEFERRED", "DESC", "DETACH", "DO",
    "EACH", "END", "EXCLUSIVE", "EXPLAIN", "FAIL", "FILTER", "FIRST", "FOLLOWING", "FOR", "FULL", "GENERATED", "GROUPS", "IF", "IGNORE", "IMMEDIATE", "INDEXED", "INITIALLY", "INNER", "INSTEAD", "KEY",
    "LAST", "LEFT", "MATCH", "MATERIALIZED", "NATURAL", "NO", "NULLS", "OF", "OFFSET", "OUTER", "OVER", "PARTITION", "PLAN", "PRAGMA", "PRECEDING", "QUERY", "RAISE", "RANGE", "RECURSIVE", "REGEXP",
    "REINDEX", "RELEASE", "RENAME", "REPLACE", "RESTRICT", "RIGHT", "ROLLBACK", "ROW", "ROWID", "ROWS", "SAVEPOINT", "STORED", "STRICT", "TEMP", "TEMPORARY", "TO", "TRIGGER", "UNBOUNDED", "VACUUM", "VIEW",
    "VIRTUAL", "WINDOW", "WITHOUT",
];

/// SQLite에서 테이블을 만들거나 바꾸는 문장의 자료형.
const SQLITE_TYPES: &[&str] = &[
    "BIGINT", "BLOB", "BOOLEAN", "CHAR", "CLOB", "DATE", "DATETIME", "DECIMAL", "DOUBLE", "FLOAT", "INT", "INTEGER", "JSON", "NCHAR", "NUMERIC", "NVARCHAR", "REAL", "SMALLINT", "TEXT", "TIME",
    "TIMESTAMP", "TINYINT", "VARCHAR",
];

/// 편집기가 강조해 보일 낱말(대문자).
pub fn keywords(dialect: Dialect) -> Vec<&'static str> {
    let extra: &[&[&str]] = match dialect {
        Dialect::Oracle => &[ORACLE_ONLY],
        Dialect::MySql => &[MYSQL_RESERVED, MYSQL_EXTRA],
        Dialect::Sqlite => &[SQLITE_RESERVED, SQLITE_SOFT, SQLITE_TYPES],
    };
    // SQLite에는 프로시저도 권한도 없어 공통 낱말 가운데 쓰지 않는 것이 많다.
    let common = if dialect == Dialect::Sqlite { &[][..] } else { COMMON };
    let mut all: Vec<&'static str> = common.iter().chain(extra.iter().flat_map(|list| list.iter())).copied().collect();
    all.sort_unstable();
    all.dedup();
    all
}

/// 포맷이 대문자로 바꿔도 되는 낱말인지. Oracle은 따옴표 없는 이름의 대소문자를 가리지 않으므로 강조하는 낱말 모두이고,
/// MySQL과 SQLite는 예약어만이다.
fn upper_ok(word: &str, dialect: Dialect) -> bool {
    // DUAL은 테이블 이름이라 쓴 대로 둔다.
    if word == "DUAL" {
        return false;
    }
    match dialect {
        Dialect::Oracle => COMMON.contains(&word) || ORACLE_ONLY.contains(&word),
        Dialect::MySql => (COMMON.contains(&word) && !MYSQL_NOT_RESERVED.contains(&word)) || MYSQL_RESERVED.contains(&word),
        Dialect::Sqlite => SQLITE_RESERVED.contains(&word),
    }
}

/// 두 DB에 모두 있는 함수. 포맷은 함수로 부른 자리(`now()`)에서만 대문자로 바꾼다: 같은 낱말이 열 이름일 수 있다.
const FUNCTIONS: &[&str] = &[
    "ABS", "ACOS", "ASCII", "ASIN", "ATAN", "ATAN2", "AVG", "CAST", "CEIL", "COALESCE", "CONCAT", "CONVERT", "COS", "COUNT", "CUME_DIST", "DENSE_RANK", "EXP", "EXTRACT", "FIRST_VALUE", "FLOOR",
    "GREATEST", "INSTR", "JSON_ARRAY", "JSON_ARRAYAGG", "JSON_OBJECT", "JSON_OBJECTAGG", "JSON_TABLE", "JSON_VALUE", "LAG", "LAST_DAY", "LAST_VALUE", "LEAD", "LEAST", "LENGTH", "LN", "LOG", "LOWER",
    "LPAD", "LTRIM", "MAX", "MIN", "MOD", "NTH_VALUE", "NTILE", "NULLIF", "PERCENT_RANK", "POWER", "RANK", "REGEXP_INSTR", "REGEXP_LIKE", "REGEXP_REPLACE", "REGEXP_SUBSTR", "REPLACE", "REVERSE",
    "ROUND", "ROW_NUMBER", "RPAD", "RTRIM", "SIGN", "SIN", "SOUNDEX", "SQRT", "STDDEV", "STDDEV_POP", "STDDEV_SAMP", "SUBSTR", "SUM", "SYSDATE", "TAN", "TRIM", "UPPER", "VARIANCE", "VAR_POP",
    "VAR_SAMP",
];

/// Oracle의 함수.
const ORACLE_FUNCTIONS: &[&str] = &[
    "ADD_MONTHS", "APPROX_COUNT_DISTINCT", "ASCIISTR", "BIN_TO_NUM", "BITAND", "CARDINALITY", "CHARTOROWID", "CHR", "COSH", "CUBE", "DECODE", "DUMP", "EMPTY_BLOB", "EMPTY_CLOB", "EXTRACTVALUE",
    "FROM_TZ", "GROUPING", "GROUPING_ID", "GROUP_ID", "HEXTORAW", "INITCAP", "INSTRB", "JSON_EXISTS", "JSON_MERGEPATCH", "JSON_QUERY", "JSON_SERIALIZE", "LENGTHB", "LISTAGG", "LNNVL", "MEDIAN",
    "MONTHS_BETWEEN", "NANVL", "NEW_TIME", "NEXT_DAY", "NLSSORT", "NLS_INITCAP", "NLS_LOWER", "NLS_UPPER", "NUMTODSINTERVAL", "NUMTOYMINTERVAL", "NVL", "NVL2", "ORA_HASH", "PERCENTILE_CONT",
    "PERCENTILE_DISC", "RATIO_TO_REPORT", "RAWTOHEX", "REGEXP_COUNT", "REMAINDER", "ROLLUP", "ROWIDTOCHAR", "SCN_TO_TIMESTAMP", "SINH", "STANDARD_HASH", "SUBSTRB", "SYS_CONNECT_BY_PATH",
    "SYS_CONTEXT", "SYS_EXTRACT_UTC", "SYS_GUID", "TANH", "TIMESTAMP_TO_SCN", "TO_BINARY_DOUBLE", "TO_BINARY_FLOAT", "TO_BLOB", "TO_CHAR", "TO_CLOB", "TO_DATE", "TO_DSINTERVAL", "TO_LOB",
    "TO_MULTI_BYTE", "TO_NCHAR", "TO_NCLOB", "TO_NUMBER", "TO_SINGLE_BYTE", "TO_TIMESTAMP", "TO_TIMESTAMP_TZ", "TO_YMINTERVAL", "TRANSLATE", "TREAT", "TRUNC", "TZ_OFFSET", "UNISTR", "UPDATEXML",
    "USERENV", "VSIZE", "WIDTH_BUCKET", "WM_CONCAT", "XMLAGG", "XMLCAST", "XMLELEMENT", "XMLFOREST", "XMLQUERY", "XMLSERIALIZE", "XMLTABLE", "XMLTYPE",
];

/// MySQL의 함수.
const MYSQL_FUNCTIONS: &[&str] = &[
    "ADDDATE", "ADDTIME", "AES_DECRYPT", "AES_ENCRYPT", "AGAINST", "ANY_VALUE", "BENCHMARK", "BIN", "BIN_TO_UUID", "BIT_AND", "BIT_COUNT", "BIT_LENGTH", "BIT_OR", "BIT_XOR", "CEILING",
    "CHARACTER_LENGTH", "CHAR_LENGTH", "COERCIBILITY", "COLLATION", "COMPRESS", "CONCAT_WS", "CONNECTION_ID", "CONV", "CONVERT_TZ", "COT", "CRC32", "CURDATE", "CURTIME", "DATE", "DATEDIFF",
    "DATE_ADD", "DATE_FORMAT", "DATE_SUB", "DAY", "DAYNAME", "DAYOFMONTH", "DAYOFWEEK", "DAYOFYEAR", "DEGREES", "ELT", "EXPORT_SET", "FIELD", "FIND_IN_SET", "FORMAT", "FORMAT_BYTES", "FOUND_ROWS",
    "FROM_BASE64", "FROM_DAYS", "FROM_UNIXTIME", "GET_FORMAT", "GET_LOCK", "GROUPING", "GROUP_CONCAT", "HEX", "HOUR", "IFNULL", "INET6_ATON", "INET6_NTOA", "INET_ATON", "INET_NTOA", "ISNULL",
    "IS_FREE_LOCK", "IS_IPV4", "IS_IPV6", "IS_USED_LOCK", "IS_UUID", "JSON_ARRAY_APPEND", "JSON_ARRAY_INSERT", "JSON_CONTAINS", "JSON_CONTAINS_PATH", "JSON_DEPTH", "JSON_EXTRACT", "JSON_INSERT",
    "JSON_KEYS", "JSON_LENGTH", "JSON_MERGE_PATCH", "JSON_MERGE_PRESERVE", "JSON_OVERLAPS", "JSON_PRETTY", "JSON_QUOTE", "JSON_REMOVE", "JSON_REPLACE", "JSON_SCHEMA_VALID", "JSON_SEARCH",
    "JSON_SET", "JSON_STORAGE_SIZE", "JSON_TYPE", "JSON_UNQUOTE", "JSON_VALID", "LAST_INSERT_ID", "LCASE", "LOCATE", "LOG10", "LOG2", "MAKEDATE", "MAKETIME", "MAKE_SET", "MD5", "MICROSECOND",
    "MID", "MINUTE", "MONTH", "MONTHNAME", "NOW", "OCT", "OCTET_LENGTH", "ORD", "PERIOD_ADD", "PERIOD_DIFF", "PI", "POSITION", "POW", "QUARTER", "QUOTE", "RADIANS", "RAND", "RANDOM_BYTES",
    "RELEASE_LOCK", "ROW_COUNT", "SECOND", "SEC_TO_TIME", "SESSION_USER", "SHA", "SHA1", "SHA2", "SLEEP", "SPACE", "STD", "STRCMP", "STR_TO_DATE", "SUBDATE", "SUBSTRING", "SUBSTRING_INDEX",
    "SUBTIME", "SYSTEM_USER", "TIME", "TIMEDIFF", "TIMESTAMP", "TIMESTAMPADD", "TIMESTAMPDIFF", "TIME_FORMAT", "TIME_TO_SEC", "TO_BASE64", "TO_DAYS", "TO_SECONDS", "TRUNCATE", "UCASE",
    "UNCOMPRESS", "UNHEX", "UNIX_TIMESTAMP", "USER", "UUID", "UUID_SHORT", "UUID_TO_BIN", "VERSION", "WEEK", "WEEKDAY", "WEEKOFYEAR", "YEAR", "YEARWEEK",
];

/// SQLite의 함수(다른 DB와 겹치는 것도 여기에 모두 적는다: `FUNCTIONS`에는 SQLite에 없는 것이 많다).
const SQLITE_FUNCTIONS: &[&str] = &[
    "ABS", "ACOS", "ACOSH", "ASIN", "ASINH", "ATAN", "ATAN2", "ATANH", "AVG", "BM25", "CAST", "CEIL", "CEILING", "CHANGES", "CHAR", "COALESCE", "CONCAT", "CONCAT_WS", "COS", "COSH", "COUNT",
    "CUME_DIST", "DATE", "DATETIME", "DEGREES", "DENSE_RANK", "EXP", "FIRST_VALUE", "FLOOR", "FORMAT", "GLOB", "GROUP_CONCAT", "HEX", "HIGHLIGHT", "IFNULL", "IIF", "INSTR", "JSON", "JSONB", "JSON_ARRAY",
    "JSON_ARRAY_LENGTH", "JSON_EACH", "JSON_ERROR_POSITION", "JSON_EXTRACT", "JSON_GROUP_ARRAY", "JSON_GROUP_OBJECT", "JSON_INSERT", "JSON_OBJECT", "JSON_PATCH", "JSON_PRETTY", "JSON_QUOTE",
    "JSON_REMOVE", "JSON_REPLACE", "JSON_SET", "JSON_TREE", "JSON_TYPE", "JSON_VALID", "JULIANDAY", "LAG", "LAST_INSERT_ROWID", "LAST_VALUE", "LEAD", "LENGTH", "LIKE", "LIKELIHOOD", "LIKELY", "LN",
    "LOG", "LOG10", "LOG2", "LOWER", "LTRIM", "MAX", "MIN", "MOD", "NTH_VALUE", "NTILE", "NULLIF", "OCTET_LENGTH", "PERCENT_RANK", "PI", "POW", "POWER", "PRINTF", "QUOTE", "RADIANS", "RAISE", "RANDOM",
    "RANDOMBLOB", "RANK", "REPLACE", "ROUND", "ROW_NUMBER", "RTRIM", "SIGN", "SIN", "SINH", "SNIPPET", "SOUNDEX", "SQLITE_VERSION", "SQRT", "STRFTIME", "STRING_AGG", "SUBSTR", "SUBSTRING", "SUM", "TAN",
    "TANH", "TIME", "TIMEDIFF", "TOTAL", "TOTAL_CHANGES", "TRIM", "TRUNC", "TYPEOF", "UNHEX", "UNICODE", "UNISTR", "UNIXEPOCH", "UNLIKELY", "UPPER", "ZEROBLOB",
];

fn is_function(word: &str, dialect: Dialect) -> bool {
    match dialect {
        Dialect::Oracle => FUNCTIONS.contains(&word) || ORACLE_FUNCTIONS.contains(&word),
        Dialect::MySql => FUNCTIONS.contains(&word) || MYSQL_FUNCTIONS.contains(&word),
        Dialect::Sqlite => SQLITE_FUNCTIONS.contains(&word),
    }
}

/// 시간 단위(`INTERVAL 1 DAY`, `EXTRACT(YEAR FROM …)`). 열 이름일 수도 있어 단위로 쓴 자리에서만 대문자로 바꾼다.
const UNITS: &[&str] = &["MICROSECOND", "SECOND", "MINUTE", "HOUR", "DAY", "WEEK", "MONTH", "QUARTER", "YEAR"];

/// 뒤에 이름이 오는 낱말: 그 뒤의 낱말은 괄호가 붙어 있어도 함수가 아니라 테이블·뷰·색인의 이름이다
/// (MySQL의 테이블 이름은 서버에 따라 대소문자를 가린다. `INSERT INTO log(a)`의 log를 LOG로 바꾸면 다른 테이블이다).
const NAMED_AFTER: &[&str] = &[
    "AS", "BODY", "CALL", "COLUMN", "CONSTRAINT", "DATABASE", "DELAYED", "EVENT", "EXEC", "EXECUTE", "EXISTS", "FULLTEXT", "FUNCTION", "HIGH_PRIORITY", "IGNORE", "INDEX", "INSERT", "INTO", "KEY",
    "LOW_PRIORITY", "PACKAGE", "PROCEDURE", "REFERENCES", "RENAME", "REPLACE", "SCHEMA", "SPATIAL", "TABLE", "TRIGGER", "TYPE", "UNIQUE", "UPDATE", "VIEW",
];

/// 테이블을 만들거나 바꾸는 문장에서 뒤에 이름이 오는 낱말: 그 뒤의 낱말은 자료형·옵션이 아니라 열·색인의 이름이다.
const NAMES_NEXT: &[&str] = &[
    "ADD", "AFTER", "ALTER", "AS", "BODY", "BY", "CALL", "CHANGE", "CHECK", "COLUMN", "CONSTRAINT", "DATABASE", "DELAYED", "DROP", "EVENT", "EXEC", "EXECUTE", "EXISTS", "FULLTEXT", "FUNCTION",
    "HIGH_PRIORITY", "IGNORE", "INDEX", "INSERT", "INTO", "KEY", "LIKE", "LOW_PRIORITY", "MODIFY", "PACKAGE", "PROCEDURE", "REFERENCES", "RENAME", "REPLACE", "SCHEMA", "SPATIAL", "TABLE", "TO",
    "TRIGGER", "TYPE", "UNIQUE", "VIEW",
];

/// MySQL에서 예약어는 아니지만 테이블을 만들거나 바꾸는 문장(CREATE·ALTER)의 머리에서 자료형·옵션으로 쓰는 낱말.
const MYSQL_DDL_WORDS: &[&str] = &[
    "ACTION", "AFTER", "ALGORITHM", "ALWAYS", "AUTO_INCREMENT", "BIT", "BOOL", "BOOLEAN", "BTREE", "CASCADE", "CHARSET", "COMMENT", "DATE", "DATETIME", "DISABLE", "ENABLE", "ENGINE", "ENUM", "FIRST",
    "GEOMETRY", "HASH", "INVISIBLE", "JSON", "MODIFY", "NCHAR", "NO", "NVARCHAR", "POINT", "ROW_FORMAT", "SERIAL", "SIGNED", "TEXT", "TIME", "TIMESTAMP", "VISIBLE", "YEAR",
];

/// Oracle에서 객체를 만들거나 바꾸는 문장(CREATE·ALTER·DROP·GRANT …)의 머리에서 쓰는 낱말(조회에서는 열 이름으로 흔해 건드리지 않는다).
const ORACLE_DDL_WORDS: &[&str] = &[
    "AFTER", "ALWAYS", "BEFORE", "BFILE", "BINARY_DOUBLE", "BINARY_FLOAT", "BITMAP", "BYTE", "CACHE", "COMPRESS", "CONSTRAINTS", "CYCLE", "DISABLE", "EACH", "EDITIONABLE", "ENABLE", "FLOAT", "GENERATED",
    "IDENTIFIED", "INSTEAD",
    "IDENTITY", "INCREMENT", "INT", "INTERVAL", "INVISIBLE", "LOCAL", "LOGGING", "LONG", "MAXVALUE", "MINVALUE", "MODIFY", "NCHAR", "NCLOB", "NOCACHE", "NOCOMPRESS", "NOLOGGING", "NOPARALLEL",
    "NOVALIDATE", "ONLINE", "PARALLEL", "PRIVILEGES", "PUBLIC", "QUOTA", "RAW", "REBUILD", "REUSE", "ROLE", "SMALLINT", "STORAGE", "TABLESPACE", "TIME", "UNLIMITED", "VALIDATE", "VARCHAR",
    "VIRTUAL", "VISIBLE", "ZONE",
];

/// CAST(… AS 자료형)에 쓰는 자료형 가운데 예약어 목록에 없는 것.
const CAST_TYPES: &[&str] = &["DATE", "DATETIME", "FLOAT", "INT", "JSON", "NCHAR", "SIGNED", "TIME", "TIMESTAMP", "VARCHAR", "YEAR"];

/// 낱말이 모두 여기에 드는 문장(트랜잭션을 여닫거나 그 성질을 정하는 문장)은 낱말을 모두 대문자로 쓴다.
const TXN_WORDS: &[&str] = &[
    "AND", "BEGIN", "CHAIN", "COMMIT", "COMMITTED", "CONSISTENT", "GLOBAL", "ISOLATION", "LEVEL", "LOCAL", "NO", "ONLY", "READ", "RELEASE", "REPEATABLE", "ROLLBACK", "SERIALIZABLE", "SESSION", "SET",
    "SNAPSHOT", "START", "TRANSACTION", "UNCOMMITTED", "WITH", "WORK", "WRITE",
];

/// MySQL의 SHOW 문장에서 이름이 나오기 전까지 쓰는 낱말(`SHOW FULL PROCESSLIST`, `SHOW CREATE TABLE …`).
const SHOW_WORDS: &[&str] = &[
    "BINARY", "CHARACTER", "CHARSET", "COLLATION", "COLUMNS", "COUNT", "CREATE", "DATABASE", "DATABASES", "ENGINE", "ENGINES", "ERRORS", "EVENT", "EVENTS", "EXTENDED", "FIELDS", "FULL", "FUNCTION",
    "GLOBAL", "GRANTS", "INDEX", "INDEXES", "KEYS", "LOGS", "MASTER", "OPEN", "PLUGINS", "PRIVILEGES", "PROCEDURE", "PROCESSLIST", "PROFILES", "REPLICA", "REPLICAS", "SCHEMA", "SCHEMAS", "SESSION",
    "SET", "SHOW", "SLAVE", "STATUS", "STORAGE", "TABLE", "TABLES", "TRIGGER", "TRIGGERS", "USER", "VARIABLES", "VIEW", "WARNINGS",
];

/// MySQL에서 낱말의 대소문자만 바꿔 쓰는 문장의 첫 낱말(이 밖의 문장은 예약어가 아닌 낱말이 많아 섞여 보이므로 그대로 둔다).
const MYSQL_RECASE: &[&str] = &["ALTER", "ANALYZE", "CALL", "CREATE", "DESC", "DESCRIBE", "DROP", "EXPLAIN", "OPTIMIZE", "RENAME", "SET", "SHOW", "TRUNCATE", "USE"];

/// 이름을 따옴표로 감싼다(Oracle과 SQLite는 `"…"`, MySQL은 `` `…` ``).
pub fn quote_name(name: &str, dialect: Dialect) -> String {
    match dialect {
        Dialect::Oracle => format!("\"{}\"", name.replace('"', "")),
        Dialect::MySql => format!("`{}`", name.replace('`', "``")),
        Dialect::Sqlite => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

// ───────────────────────── 포맷 ─────────────────────────

/// SQL을 보기 좋게 다시 쓴다: 절(SELECT·FROM·WHERE …)마다 줄을 바꾸고, 목록은 한 줄에 하나씩 들여 쓰고,
/// 예약어와 함수 이름(`NOW()`, `COUNT(*)`)은 대문자로 쓴다. 테이블·열의 이름은 쓴 그대로 둔다.
///
/// 줄을 다시 짜는 것은 조회와 INSERT·UPDATE·DELETE·MERGE, CREATE TABLE·VIEW뿐이다. PL/SQL 블록과 그 밖의 문장은 줄과
/// 띄어쓰기를 그대로 두고 낱말의 대소문자만 바꾼다(MySQL은 예약어가 아닌 낱말이 많은 문장과 프로시저 본문을 그대로 둔다).
/// 문장 사이의 주석과 끝 표시(`;`, `/`, DELIMITER 줄)도 그대로 둔다. 다시 쓴 글의 낱말이 원문과 하나라도 다르면 원문을 돌려준다.
pub fn format(source: &str, dialect: Dialect) -> String {
    let statements = split(source, dialect);
    let mut out = String::new();
    let mut at = 0;
    for statement in &statements {
        push_gap(&mut out, &source[at..statement.start], true);
        out.push_str(&format_statement(statement, dialect));
        at = statement.end;
    }
    push_gap(&mut out, &source[at..], false);
    // 줄을 바꾸면서 문장이 달리 나뉘게 되어도 안 된다(줄의 처음에서만 알아보는 SET·DELIMITER 줄이 새로 생기는 경우).
    let again = split(&out, dialect);
    let same_split = again.len() == statements.len() && statements.iter().zip(&again).all(|(a, b)| a.kind == b.kind && same_tokens(&a.text, &b.text, dialect));
    if same_split && same_tokens(source, &out, dialect) {
        out
    } else {
        source.to_string()
    }
}

/// 문장 사이의 글(끝 표시, 주석, 빈 줄)을 다듬어 붙인다: 줄 끝의 공백을 떼고 빈 줄은 하나까지만 남긴다.
fn push_gap(out: &mut String, gap: &str, more: bool) {
    let lines: Vec<&str> = gap.split('\n').map(str::trim_end).collect();
    let mut text = String::new();
    let mut empties = 0;
    for (n, line) in lines.iter().enumerate() {
        if n > 0 {
            if line.is_empty() && n + 1 < lines.len() {
                empties += 1;
                if empties > 1 {
                    continue;
                }
            } else {
                empties = 0;
            }
            text.push('\n');
        }
        text.push_str(if n == 0 { line.trim_start() } else { line });
    }
    if out.is_empty() {
        text = text.trim_start().to_string();
    } else if text.starts_with("--") || text.starts_with("/*") || text.starts_with('#') {
        // 문장 뒤에 붙은 주석은 한 칸 띄운다. 끝 표시(`;`, `$$`)는 원문처럼 붙여 둔다.
        out.push(' ');
    }
    if more {
        if !text.ends_with('\n') && !(out.is_empty() && text.is_empty()) {
            text.push('\n');
        }
    } else {
        let ended = gap.ends_with('\n');
        text = text.trim_end().to_string();
        if ended && !(out.is_empty() && text.is_empty()) {
            text.push('\n');
        }
    }
    out.push_str(&text);
}

fn format_statement(statement: &Statement, dialect: Dialect) -> String {
    let words = outline(&statement.text, dialect);
    let first = words.first().map_or("", |(word, _)| word.as_str());
    let open = statement.text.starts_with('(');
    // CREATE가 만드는 것(본문에 CREATE TABLE이 든 프로시저를 테이블 만들기로 보지 않는다).
    let made = if first == "CREATE" {
        words.iter().take(7).filter(|(_, depth)| *depth == 0).map(|(word, _)| word.as_str()).find(|word| matches!(*word, "TABLE" | "VIEW" | "PROCEDURE" | "FUNCTION" | "TRIGGER" | "EVENT" | "PACKAGE" | "TYPE"))
    } else {
        None
    };
    let wanted = match statement.kind {
        Kind::Query => open || matches!(first, "SELECT" | "WITH"),
        Kind::Dml => matches!(first, "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "REPLACE" | "WITH"),
        Kind::Ddl => matches!(made, Some("TABLE" | "VIEW")),
        _ => false,
    };
    // 실행 주석이 든 문장은 건드리지 않는다(여는 표시와 닫는 표시 사이가 흩어진다).
    if dialect == Dialect::MySql && statement.text.contains("/*!") {
        return statement.text.clone();
    }
    // Oracle의 자바 소스(CREATE JAVA SOURCE … AS 자바 코드)는 SQL이 아니다: 자바는 대소문자를 가린다.
    if dialect == Dialect::Oracle && first == "CREATE" && words.iter().take(8).any(|(word, depth)| *depth == 0 && word == "JAVA") {
        return statement.text.clone();
    }
    if wanted {
        return pretty(&statement.text, dialect).unwrap_or_else(|| statement.text.clone());
    }
    // MySQL의 프로시저·함수·트리거·이벤트는 본문의 낱말(BEGIN, END, HANDLER …)이 예약어가 아니어서 섞여 보인다: 그대로 둔다.
    // SQLite의 트리거도 같다.
    if dialect != Dialect::Oracle && matches!(made, Some("PROCEDURE" | "FUNCTION" | "TRIGGER" | "EVENT")) {
        return statement.text.clone();
    }
    recase(&statement.text, dialect)
}

/// 글을 포맷할 낱말들로 자른다(공백은 뺀다).
fn pieces_of(text: &str, dialect: Dialect) -> Vec<Piece<'_>> {
    let mut pieces = Vec::new();
    let (mut spaced, mut own_line) = (false, false);
    for token in lex(text, dialect) {
        let part = &text[token.start..token.end];
        if token.kind == Tok::Space {
            spaced = true;
            own_line |= part.contains('\n');
            continue;
        }
        // 바인드 변수와 MySQL 변수는 예약어와 견주지 않는다.
        let upper = if token.kind == Tok::Word && !part.starts_with([':', '@']) { part.to_ascii_uppercase() } else { String::new() };
        pieces.push(Piece { kind: token.kind, text: part, upper, start: token.start, end: token.end, spaced, own_line });
        spaced = false;
        own_line = false;
    }
    pieces
}

/// 줄과 띄어쓰기는 그대로 두고 낱말의 대소문자만 바꾼다(다시 쓰지 않는 문장에 쓴다).
fn recase(text: &str, dialect: Dialect) -> String {
    let pieces = pieces_of(text, dialect);
    let casing = Casing::new(&pieces, dialect);
    if dialect == Dialect::MySql && !casing.all && !MYSQL_RECASE.contains(&casing.verb) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (i, piece) in pieces.iter().enumerate() {
        if casing.upper(i) {
            out.push_str(&text[at..piece.start]);
            out.push_str(&piece.upper);
            at = piece.end;
        }
    }
    out.push_str(&text[at..]);
    out
}

/// 낱말을 대문자로 쓸지 정한다. 예약어는 대문자로 쓰고, 이름으로도 쓰이는 낱말(함수, 자료형, 시간 단위 …)은
/// 앞뒤 낱말로 보아 그렇게 쓴 자리에서만 바꾼다. 이름은 건드리지 않는다: MySQL의 테이블 이름은 서버에 따라
/// 대소문자를 가리고, 열 이름은 쓴 그대로 결과의 머리가 된다.
struct Casing<'a> {
    pieces: &'a [Piece<'a>],
    dialect: Dialect,
    /// 문장의 첫 낱말(대문자)과 그 자리. 낱말로 시작하지 않으면 빈 글.
    verb: &'a str,
    first: usize,
    /// 객체를 만들거나 바꾸는 문장이면 그 머리가 끝나는 자리(조회나 본문이 시작되는 곳, 없으면 끝). 아니면 0.
    head: usize,
    /// 낱말마다의 괄호 깊이.
    depth: Vec<usize>,
    /// CREATE INDEX 문장이다(`ON 테이블(열)`의 테이블은 함수가 아니다).
    index: bool,
    /// 트랜잭션 문장이다: 낱말을 모두 대문자로 쓴다. `keep`은 그대로 둘 세이브포인트 이름의 자리.
    all: bool,
    keep: Option<usize>,
    /// MySQL의 SHOW 문장에서 이름이 나오기 전까지의 끝 자리.
    show: usize,
}

impl<'a> Casing<'a> {
    fn new(pieces: &'a [Piece<'a>], dialect: Dialect) -> Casing<'a> {
        let solid: Vec<usize> = (0..pieces.len()).filter(|&k| pieces[k].kind != Tok::Comment).collect();
        let mut depth = vec![0; pieces.len()];
        let mut level = 0usize;
        for (k, piece) in pieces.iter().enumerate() {
            if piece.kind == Tok::Punct && piece.text == ")" {
                level = level.saturating_sub(1);
            }
            depth[k] = level;
            if piece.kind == Tok::Punct && piece.text == "(" {
                level += 1;
            }
        }
        // 첫 낱말(여는 괄호는 건너뛴다).
        let first = solid.iter().copied().find(|&k| pieces[k].text != "(").filter(|&k| pieces[k].kind == Tok::Word && !pieces[k].upper.is_empty());
        let verb: &'a str = first.map_or("", |k| pieces[k].upper.as_str());
        let word = |k: usize| pieces[k].upper.as_str();
        let ddl = matches!(verb, "CREATE" | "ALTER" | "DROP" | "GRANT" | "REVOKE" | "TRUNCATE" | "RENAME" | "COMMENT" | "ANALYZE" | "AUDIT" | "PURGE" | "FLASHBACK");
        let head = if matches!(verb, "CREATE" | "ALTER") {
            solid.iter().copied().find(|&k| depth[k] == 0 && matches!(word(k), "AS" | "IS" | "SELECT" | "BEGIN" | "DECLARE")).unwrap_or(pieces.len())
        } else if ddl {
            pieces.len()
        } else {
            0
        };
        let index = verb == "CREATE" && solid.iter().take(4).any(|&k| word(k) == "INDEX");
        // 낱말만으로 된 문장(START TRANSACTION READ ONLY, ROLLBACK TO SAVEPOINT 이름 …).
        let names: Vec<&str> = solid.iter().map(|&k| word(k)).collect();
        let (mut all, mut keep) = (false, None);
        if !names.is_empty() && names.iter().all(|name| !name.is_empty()) {
            let starts = matches!(verb, "START" | "BEGIN" | "COMMIT" | "ROLLBACK") || (verb == "SET" && names.contains(&"TRANSACTION"));
            if starts && names.iter().all(|name| TXN_WORDS.contains(name)) {
                all = true;
            } else if matches!(verb, "SAVEPOINT" | "RELEASE" | "ROLLBACK") && names.len() >= 2 && names[..names.len() - 1].iter().all(|name| matches!(*name, "ROLLBACK" | "WORK" | "TO" | "SAVEPOINT" | "RELEASE")) {
                all = true;
                keep = solid.last().copied();
            }
        }
        let mut show = 0;
        if dialect == Dialect::MySql && verb == "SHOW" {
            let mut create = false;
            for &k in &solid {
                if !SHOW_WORDS.contains(&word(k)) {
                    break;
                }
                show = k + 1;
                // CREATE 뒤의 종류(TABLE, VIEW …)와 ENGINE 다음은 이름이다.
                if word(k) == "CREATE" {
                    create = true;
                } else if (create && word(k) != "SHOW") || word(k) == "ENGINE" {
                    break;
                }
            }
        }
        Casing { pieces, dialect, verb, first: first.unwrap_or(usize::MAX), head, depth, index, all, keep, show }
    }

    /// 주석을 빼고 n번째 뒤(음수면 앞)의 낱말.
    fn at(&self, i: usize, n: isize) -> Option<&Piece<'a>> {
        let count = n.unsigned_abs() - 1;
        if n < 0 {
            self.pieces[..i].iter().rev().filter(|piece| piece.kind != Tok::Comment).nth(count)
        } else {
            self.pieces[i + 1..].iter().filter(|piece| piece.kind != Tok::Comment).nth(count)
        }
    }

    fn word(&self, i: usize, n: isize) -> &str {
        self.at(i, n).map_or("", |piece| piece.upper.as_str())
    }

    /// 점으로 이어진 이름의 한 부분이다(`t.date`): 예약어로 보지 않는다.
    fn dotted(&self, i: usize) -> bool {
        self.at(i, -1).is_some_and(|piece| piece.text == ".") || self.at(i, 1).is_some_and(|piece| piece.text == ".")
    }

    /// MySQL 8.0에서야 예약어가 된 낱말을 예약어로 쓴 자리인지(아니면 이름일 수 있다).
    fn soft_keyword(&self, i: usize) -> bool {
        let prev = self.word(i, -1);
        let next = self.at(i, 1);
        let next_word = next.map_or("", |piece| piece.upper.as_str());
        let opens = next.is_some_and(|piece| piece.text == "(");
        let frame = matches!(next_word, "BETWEEN" | "UNBOUNDED" | "CURRENT") || next.is_some_and(|piece| piece.kind == Tok::Number);
        match self.pieces[i].upper.as_str() {
            "OVER" | "LATERAL" => opens,
            "RECURSIVE" => prev == "WITH",
            "FUNCTION" => matches!(prev, "CREATE" | "DROP" | "ALTER" | "REPLACE" | "AGGREGATE"),
            "EXCEPT" | "INTERSECT" => opens || matches!(next_word, "SELECT" | "ALL" | "DISTINCT" | "TABLE" | "VALUES"),
            "OF" => matches!(prev, "UPDATE" | "SHARE"),
            "ROW" => opens || matches!(prev, "EACH" | "CURRENT"),
            "ROWS" | "GROUPS" => frame,
            _ => false,
        }
    }

    /// 함수로 부른 자리다: 뒤에 괄호가 있고, 테이블이나 색인의 이름이 올 자리가 아니다.
    fn calls(&self, i: usize) -> bool {
        // MySQL은 함수 이름과 괄호를 붙여 써야 함수로 읽는다.
        if !self.at(i, 1).is_some_and(|piece| piece.text == "(" && !(self.dialect == Dialect::MySql && piece.spaced)) {
            return false;
        }
        if let Some(prev) = self.at(i, -1) {
            if prev.text == ")" || NAMED_AFTER.contains(&prev.upper.as_str()) || (self.index && prev.upper == "ON") {
                return false;
            }
        }
        !self.lists_columns(i)
    }

    /// 이름 뒤에 열 목록을 적은 것이다(`WITH log(a, b) AS (…)`): 괄호가 닫힌 뒤에 `AS (`가 온다.
    fn lists_columns(&self, i: usize) -> bool {
        let mut level = 0usize;
        let mut rest = self.pieces.iter().skip(i + 1).filter(|piece| piece.kind != Tok::Comment);
        for piece in rest.by_ref() {
            if piece.kind != Tok::Punct {
                continue;
            }
            match piece.text {
                "(" => level += 1,
                ")" => {
                    level = level.saturating_sub(1);
                    if level == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
        rest.next().is_some_and(|piece| piece.upper == "AS") && rest.next().is_some_and(|piece| piece.text == "(")
    }

    /// 그 낱말을 감싼 괄호 앞의 낱말(`CAST(a AS date)`의 CAST). 없으면 빈 글.
    fn caller(&self, i: usize) -> &str {
        let mut level = 0usize;
        let mut back = self.pieces[..i].iter().rev().filter(|piece| piece.kind != Tok::Comment);
        for piece in back.by_ref() {
            if piece.kind != Tok::Punct {
                continue;
            }
            match piece.text {
                ")" => level += 1,
                "(" if level == 0 => return back.next().map_or("", |piece| piece.upper.as_str()),
                "(" => level -= 1,
                _ => {}
            }
        }
        ""
    }

    /// 그 낱말을 대문자로 쓴다.
    fn upper(&self, i: usize) -> bool {
        let piece = &self.pieces[i];
        if piece.kind != Tok::Word || piece.upper.is_empty() || self.dotted(i) {
            return false;
        }
        if self.all {
            return self.keep != Some(i);
        }
        let word = piece.upper.as_str();
        let soft = self.dialect == Dialect::MySql && MYSQL_SOFT.contains(&word) && !self.soft_keyword(i);
        (upper_ok(word, self.dialect) && !soft) || (is_function(word, self.dialect) && self.calls(i)) || (self.dialect == Dialect::Sqlite && self.sqlite_word(i, word)) || self.placed(i, word)
    }

    /// SQLite: 이름으로도 쓸 수 있는 낱말(`SQLITE_SOFT`)을 예약어로 쓴 자리인지.
    fn sqlite_word(&self, i: usize, word: &str) -> bool {
        let (prev, next) = (self.at(i, -1), self.at(i, 1));
        let before = prev.map_or("", |piece| piece.upper.as_str());
        let after = next.map_or("", |piece| piece.upper.as_str());
        let is = |piece: Option<&Piece>, text: &str| piece.is_some_and(|piece| piece.kind == Tok::Punct && piece.text == text);
        let leads = i == self.first;
        // 앞에 값(열, 숫자, 닫는 괄호)이 있다.
        let operand = is(prev, ")") || prev.is_some_and(|piece| matches!(piece.kind, Tok::Name | Tok::Number | Tok::Text) || (piece.kind == Tok::Word && !SQLITE_RESERVED.contains(&before) && before != "BY"));
        let ends = next.is_none() || is(next, ",") || is(next, ")");
        let ddl = matches!(self.verb, "CREATE" | "ALTER");
        match word {
            "ANALYZE" | "ATTACH" | "BEGIN" | "DETACH" | "EXPLAIN" | "PRAGMA" | "REINDEX" | "RELEASE" | "SAVEPOINT" | "VACUUM" => leads,
            "ASC" | "DESC" => operand && (ends || matches!(after, "NULLS" | "LIMIT" | "ROWS" | "RANGE" | "GROUPS" | "UNION" | "EXCEPT" | "INTERSECT")),
            "BY" => matches!(before, "GROUP" | "ORDER" | "PARTITION" | "INDEXED"),
            "INNER" | "LEFT" | "RIGHT" | "FULL" | "CROSS" | "NATURAL" | "OUTER" => matches!(after, "JOIN" | "INNER" | "LEFT" | "RIGHT" | "FULL" | "CROSS" | "OUTER"),
            "MATCH" | "REGEXP" => operand && !ends && !matches!(after, "FROM" | "WHERE" | "AS"),
            "KEY" => matches!(before, "PRIMARY" | "FOREIGN"),
            "IF" => matches!(after, "EXISTS" | "NOT"),
            "REPLACE" => leads || before == "OR",
            "TEMP" | "TEMPORARY" => before == "CREATE",
            "VIEW" | "TRIGGER" => matches!(before, "CREATE" | "TEMP" | "TEMPORARY" | "DROP"),
            "VIRTUAL" => before == "CREATE" || (ddl && is(prev, ")")),
            "STORED" => ddl && is(prev, ")"),
            "GENERATED" => after == "ALWAYS",
            "ALWAYS" => before == "GENERATED",
            "COLUMN" => self.verb == "ALTER" && matches!(before, "ADD" | "RENAME" | "DROP"),
            "RENAME" => self.verb == "ALTER" && operand,
            "TO" => (self.verb == "ALTER" && operand) || self.verb == "ROLLBACK",
            "WITHOUT" => after == "ROWID",
            "ROWID" => before == "WITHOUT",
            "STRICT" => self.verb == "CREATE" && self.depth[i] == 0 && (is(prev, ")") || is(prev, ",")),
            "CONFLICT" => before == "ON",
            "DO" => matches!(after, "NOTHING" | "UPDATE"),
            "ABORT" | "FAIL" | "IGNORE" | "ROLLBACK" => leads || before == "CONFLICT" || before == "OR",
            "CASCADE" | "RESTRICT" => matches!(before, "DELETE" | "UPDATE"),
            "NO" => after == "ACTION",
            "ACTION" => before == "NO",
            "INITIALLY" => matches!(after, "DEFERRED" | "IMMEDIATE"),
            "DEFERRED" | "IMMEDIATE" | "EXCLUSIVE" => matches!(before, "INITIALLY" | "BEGIN"),
            "RECURSIVE" => before == "WITH",
            "MATERIALIZED" => matches!(before, "AS" | "NOT"),
            "QUERY" => before == "EXPLAIN",
            "PLAN" => before == "QUERY",
            "DATABASE" => matches!(before, "ATTACH" | "DETACH"),
            "INDEXED" => after == "BY" || before == "NOT",
            "OFFSET" => prev.is_some_and(|piece| piece.kind == Tok::Number) && self.word(i, -2) == "LIMIT",
            "OVER" => is(prev, ")"),
            "FILTER" => is(prev, ")") && is(next, "("),
            "PARTITION" => after == "BY",
            "WINDOW" => self.at(i, 2).is_some_and(|piece| piece.upper == "AS"),
            "ROWS" | "RANGE" | "GROUPS" => matches!(after, "BETWEEN" | "UNBOUNDED" | "CURRENT") || next.is_some_and(|piece| piece.kind == Tok::Number),
            "CURRENT" => after == "ROW",
            "ROW" => matches!(before, "CURRENT" | "EACH"),
            "UNBOUNDED" => matches!(after, "PRECEDING" | "FOLLOWING"),
            "PRECEDING" | "FOLLOWING" => before == "UNBOUNDED" || prev.is_some_and(|piece| piece.kind == Tok::Number),
            "NULLS" => matches!(after, "FIRST" | "LAST"),
            "FIRST" | "LAST" => before == "NULLS",
            _ => before == "AS" && SQLITE_TYPES.contains(&word) && self.caller(i) == "CAST",
        }
    }

    /// 예약어는 아니지만 앞뒤로 보아 이름일 수 없는 자리에 쓴 낱말이다.
    fn placed(&self, i: usize, word: &str) -> bool {
        let prev = self.at(i, -1);
        let next = self.at(i, 1);
        let before = prev.map_or("", |piece| piece.upper.as_str());
        let after = next.map_or("", |piece| piece.upper.as_str());
        let is = |piece: Option<&Piece>, text: &str| piece.is_some_and(|piece| piece.kind == Tok::Punct && piece.text == text);
        // 값: 숫자, 문자열, 바인드 변수.
        let value = |piece: Option<&Piece>| piece.is_some_and(|piece| matches!(piece.kind, Tok::Number | Tok::Text) || (piece.kind == Tok::Word && piece.upper.is_empty()) || piece.text == "?");
        let mysql = self.dialect == Dialect::MySql;

        if UNITS.contains(&word) {
            let back = self.at(i, -2);
            let back_word = back.map_or("", |piece| piece.upper.as_str());
            let amount = prev.is_some_and(|piece| matches!(piece.kind, Tok::Number | Tok::Text | Tok::Word)) || is(prev, "?");
            let signed = back.is_some_and(|piece| matches!(piece.text, "+" | "-")) && self.word(i, -3) == "INTERVAL";
            if before == "INTERVAL"
                || (amount && (back_word == "INTERVAL" || signed))
                || (is(prev, "(") && back_word == "EXTRACT" && after == "FROM")
                || (is(prev, "(") && is(next, ",") && matches!(back_word, "TIMESTAMPDIFF" | "TIMESTAMPADD"))
                // INTERVAL '1-2' YEAR TO MONTH, INTERVAL DAY(2) TO SECOND. 이름을 바꾸는 문장(RENAME TABLE day TO year)의 이름은 건드리지 않는다.
                || (before == "TO" && back.is_some_and(|piece| piece.text == ")" || UNITS.contains(&piece.upper.as_str())) && self.pieces[i.saturating_sub(8)..i].iter().any(|piece| piece.upper == "INTERVAL"))
            {
                return true;
            }
        }
        if word == "INTERVAL" && next.is_some_and(|piece| piece.kind == Tok::Text) {
            return true;
        }
        // 문장의 첫 낱말(TRUNCATE는 MySQL에서 예약어가 아니고, EXEC는 SQL*Plus의 명령이다).
        if i == self.first && (word == "TRUNCATE" || (word == "EXEC" && !mysql)) {
            return true;
        }
        // JSON_TABLE(… COLUMNS (이름 자료형 PATH '…'))
        if (word == "COLUMNS" && is(next, "(") && matches!(self.caller(i), "JSON_TABLE" | "XMLTABLE")) || (word == "PATH" && next.is_some_and(|piece| piece.kind == Tok::Text) && self.caller(i) == "COLUMNS") {
            return true;
        }
        if mysql {
            let hit = match word {
                "OFFSET" => value(prev) && self.word(i, -2) == "LIMIT",
                "CURRENT" => after == "ROW",
                "UNBOUNDED" => matches!(after, "PRECEDING" | "FOLLOWING"),
                "PRECEDING" | "FOLLOWING" => before == "UNBOUNDED" || prev.is_some_and(|piece| piece.kind == Tok::Number) || UNITS.contains(&before),
                "ESCAPE" => next.is_some_and(|piece| piece.kind == Tok::Text) && (value(prev) || is(prev, ")")),
                "SHARE" => before == "FOR" || (before == "IN" && after == "MODE"),
                "MODE" => matches!(before, "SHARE" | "BOOLEAN" | "LANGUAGE"),
                "BOOLEAN" if before == "IN" && after == "MODE" => true,
                "LANGUAGE" => before == "NATURAL" && after == "MODE",
                "NOWAIT" => matches!(before, "UPDATE" | "SHARE") || self.word(i, -2) == "OF",
                "SKIP" => after == "LOCKED",
                "LOCKED" => before == "SKIP",
                "ROLLUP" => before == "WITH",
                "DUPLICATE" => before == "ON" && after == "KEY",
                "AGAINST" => is(next, "(") && is(prev, ")"),
                "ANY" | "SOME" => is(next, "(") && prev.is_some_and(|piece| piece.kind == Tok::Punct && matches!(piece.text, "=" | "<" | ">" | "<=" | ">=" | "<>" | "!=")),
                "TEMPORARY" => matches!(before, "CREATE" | "DROP"),
                "NAMES" => before == "SET" && self.verb == "SET",
                "GLOBAL" | "SESSION" | "LOCAL" | "PERSIST" => self.verb == "SET" && (before == "SET" || is(prev, ",")) && next.is_some_and(|piece| piece.kind == Tok::Word),
                "IDENTIFIED" => matches!(after, "BY" | "WITH"),
                "USER" | "ROLE" => i == self.first + 1 && matches!(before, "CREATE" | "DROP" | "ALTER" | "RENAME"),
                "VIEW" | "EVENT" | "SERVER" => i < self.head && matches!(before, "CREATE" | "REPLACE" | "DROP" | "ALTER" | "DEFINER" | "INVOKER" | "MERGE" | "UNDEFINED" | "TEMPTABLE"),
                _ => false,
            };
            if hit || i < self.show {
                return true;
            }
        }
        if before == "AS" && CAST_TYPES.contains(&word) && matches!(self.caller(i), "CAST" | "TRY_CAST") {
            return true;
        }
        // 테이블을 만들거나 바꾸는 문장의 자료형과 옵션. 이름이 올 자리(목록의 첫 낱말, ADD·MODIFY의 다음 …)는 뺀다.
        let listed = match self.dialect {
            Dialect::Oracle => ORACLE_DDL_WORDS.contains(&word),
            // 계정·역할을 만들고 바꾸는 문장은 뺀다: 그 이름은 대소문자를 가리고 따옴표 없이도 적는다(date@localhost처럼 자료형과 같은 이름일 수 있다).
            Dialect::MySql => MYSQL_DDL_WORDS.contains(&word) && matches!(self.verb, "CREATE" | "ALTER") && !matches!(self.word(self.first, 1), "USER" | "ROLE"),
            Dialect::Sqlite => SQLITE_TYPES.contains(&word) && matches!(self.verb, "CREATE" | "ALTER"),
        };
        if !listed || i >= self.head || self.depth[i] > 1 {
            return false;
        }
        let names_next = NAMES_NEXT.contains(&before) && !(self.dialect == Dialect::Oracle && matches!(before, "DROP" | "ALTER")) && !matches!(word, "PUBLIC" | "IDENTITY");
        // CHANGE [COLUMN] 옛이름 새이름 자료형
        let renamed = self.word(i, -2) == "CHANGE" || (self.word(i, -2) == "COLUMN" && self.word(i, -3) == "CHANGE");
        !(names_next || renamed || is(prev, "(") || is(prev, ".") || (is(prev, ",") && self.depth[i] > 0))
    }
}

/// 편집기의 글 `before` 뒤에 새 문장 `statement`를 붙일 때 둘 사이에 넣을 글.
///
/// 앞의 글이 끝나지 않았으면 새 문장이 거기에 이어져 한 문장으로 실행된다(끝에 `;`가 없는 조회, `;`가 주석 안에 있는 줄,
/// `/`가 있어야 끝나는 Oracle의 패키지·타입, DELIMITER를 바꿔 둔 MySQL 글). 그래서 글자를 보고 짐작하지 않고, 붙여서 나눠 보아
/// 새 문장이 따로 떨어지는 가장 짧은 것을 고른다. 어떻게 해도 떨어지지 않으면(닫지 않은 주석·문자열) `None`이다.
pub fn joiner(before: &str, statement: &str, dialect: Dialect) -> Option<&'static str> {
    let body = before.trim_end();
    if body.is_empty() {
        return Some("");
    }
    let wanted = split(statement, dialect);
    let [wanted] = wanted.as_slice() else { return None };
    let had = split(body, dialect).len();
    let glues: &[&str] = match dialect {
        Dialect::Oracle => &["\n\n", ";\n\n", "\n;\n\n", "\n/\n\n", ";\n/\n\n", "\n;\n/\n\n"],
        Dialect::MySql => &["\n\n", ";\n\n", "\n;\n\n", "\nDELIMITER ;\n\n"],
        Dialect::Sqlite => &["\n\n", ";\n\n", "\n;\n\n"],
    };
    glues.iter().copied().find(|glue| {
        let whole = format!("{body}{glue}{statement}");
        let parts = split(&whole, dialect);
        // 앞의 글이 나뉘는 모양은 그대로이고(문장 수가 하나 늘고) 마지막 문장이 바로 넣은 문장이다.
        parts.len() == had + 1 && parts.last().is_some_and(|last| last.text == wanted.text && last.kind == wanted.kind)
    })
}

/// 두 글의 낱말이 같은지(공백과 대소문자만 다른지). 포맷이 뜻을 바꾸지 않았는지 볼 때 쓴다.
fn same_tokens(before: &str, after: &str, dialect: Dialect) -> bool {
    let solid = |text: &str| -> Vec<(Tok, String)> {
        lex(text, dialect)
            .into_iter()
            .filter(|t| t.kind != Tok::Space)
            .map(|t| {
                let part = &text[t.start..t.end];
                (t.kind, if t.kind == Tok::Word { part.to_ascii_uppercase() } else { part.trim_end().to_string() })
            })
            .collect()
    };
    solid(before) == solid(after)
}

/// 포맷할 글의 낱말 하나.
struct Piece<'a> {
    kind: Tok,
    text: &'a str,
    /// 낱말이면 대문자로 바꾼 것(그 밖에는 빈 글).
    upper: String,
    /// 원문에서의 자리.
    start: usize,
    end: usize,
    /// 원문에서 앞에 공백이 있었다.
    spaced: bool,
    /// 원문에서 앞에 줄 바꿈이 있었다(주석을 제 줄에 둘지 볼 때 쓴다).
    own_line: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum FrameKind {
    Top,
    /// 괄호 안의 조회.
    Sub,
    /// 그 밖의 괄호(함수의 인자, IN 목록 …): 줄을 바꾸지 않는다.
    Inline,
    Case,
    /// CREATE TABLE의 열 목록.
    Columns,
}

#[derive(Clone, Copy, PartialEq)]
enum Clause {
    None,
    Select,
    From,
    Update,
    With,
    Limit,
    /// MySQL의 ON DUPLICATE KEY UPDATE.
    Dup,
    Other,
}

struct Frame {
    kind: FrameKind,
    /// 이 틀에서 절이 시작하는 들여쓰기(칸 수가 아니라 단계).
    indent: usize,
    clause: Clause,
    /// 쉼표마다 줄을 바꾼다.
    list: bool,
    /// AND·OR마다 줄을 바꾼다.
    cond: bool,
    /// BETWEEN 뒤의 AND를 기다린다.
    between: bool,
}

impl Frame {
    fn new(kind: FrameKind, indent: usize) -> Frame {
        Frame { kind, indent, clause: Clause::None, list: false, cond: false, between: false }
    }
}

/// 뒤에 괄호가 오면 띄어 쓰는 낱말(함수 이름이 아니다).
const SPACED_BEFORE_PAREN: &[&str] = &[
    "ALL", "AND", "ANY", "AS", "BETWEEN", "BY", "CASE", "ELSE", "EXCEPT", "EXISTS", "FROM", "HAVING", "IN", "INTERSECT", "INTO", "IS", "JOIN", "LIKE", "LIMIT", "MINUS", "NOT", "ON", "OR",
    "OVER", "RECURSIVE", "RETURNING", "SELECT", "SET", "SOME", "THEN", "UNION", "UPDATE", "USING", "WHEN", "WHERE", "WITH",
];

/// 원문의 띄어쓰기를 따르는 기호(단항·이항을 가릴 수 없거나 붙여 써야 하는 것).
const TIGHT: &[&str] = &[".", "+", "-", "*", "/", "%", "->", "->>", "@", "!", "~", "^", "&", "|", "..", "<<", ">>", ":", "[", "]"];

/// 목록이 어디서 끝나는지 볼 때 멈추는 낱말(다음 절의 시작).
const STOPS: &[&str] = &[
    "SELECT", "FROM", "WHERE", "GROUP", "HAVING", "ORDER", "LIMIT", "UNION", "INTERSECT", "MINUS", "EXCEPT", "INTO", "VALUES", "SET", "RETURNING", "FETCH", "OFFSET", "CONNECT", "START", "JOIN",
    "INNER", "LEFT", "RIGHT", "FULL", "CROSS", "NATURAL", "STRAIGHT_JOIN", "ON", "USING", "WHEN", "FOR", "LOCK",
];

const INDENT: &str = "    ";

struct Printer<'a> {
    pieces: &'a [Piece<'a>],
    dialect: Dialect,
    casing: Casing<'a>,
    out: String,
    /// `out`에서 지금 줄이 시작하는 자리와 그 줄의 들여쓰기.
    line_start: usize,
    line_indent: usize,
    /// 지금 줄에 아직 아무것도 쓰지 않았다.
    fresh: bool,
    frames: Vec<Frame>,
    /// 마지막으로 쓴 낱말(주석 제외).
    prev: Option<usize>,
    last_comment: bool,
    /// 줄 주석을 썼다: 다음 것은 새 줄에 써야 한다.
    must_break: bool,
    /// 다음 항목부터 목록을 새 줄에 놓는다.
    pending_list: bool,
    /// CREATE TABLE·VIEW의 머리(조회가 시작되기 전): 절을 나누지 않는다.
    ddl_head: bool,
    create_table: bool,
    merge: bool,
}

impl<'a> Printer<'a> {
    fn frame(&self) -> &Frame {
        self.frames.last().expect("맨 위 틀은 늘 있다")
    }

    fn frame_mut(&mut self) -> &mut Frame {
        self.frames.last_mut().expect("맨 위 틀은 늘 있다")
    }

    /// 새 줄을 시작한다. 지금 줄이 비어 있으면 들여쓰기만 바꾼다.
    fn newline(&mut self, indent: usize) {
        if self.fresh {
            self.out.truncate(self.line_start);
        } else {
            let kept = self.out.trim_end_matches(' ').len();
            self.out.truncate(kept);
            self.out.push('\n');
            self.line_start = self.out.len();
        }
        self.out.push_str(&INDENT.repeat(indent));
        self.line_indent = indent;
        self.fresh = true;
        self.must_break = false;
    }

    /// 주석이 아닌 앞·뒤 낱말.
    fn neighbor(&self, i: usize, back: bool) -> Option<&Piece<'a>> {
        if back {
            self.pieces[..i].iter().rev().find(|piece| piece.kind != Tok::Comment)
        } else {
            self.pieces[i + 1..].iter().find(|piece| piece.kind != Tok::Comment)
        }
    }

    fn next_word(&self, i: usize) -> &str {
        self.neighbor(i, false).map_or("", |piece| piece.upper.as_str())
    }

    /// 주석을 빼고 n번째 뒤의 낱말(낱말이 아니면 빈 글).
    fn word_after(&self, i: usize, n: usize) -> &str {
        self.pieces[i + 1..].iter().filter(|piece| piece.kind != Tok::Comment).nth(n - 1).map_or("", |piece| piece.upper.as_str())
    }

    fn prev_word(&self) -> &str {
        self.prev.map_or("", |p| self.pieces[p].upper.as_str())
    }

    /// 뒤에 괄호를 붙여 썼다: 함수처럼 쓴 낱말이다(`LEFT(a, 2)`).
    fn called(&self, i: usize) -> bool {
        self.neighbor(i, false).is_some_and(|piece| piece.text == "(" && !piece.spaced)
    }

    fn dotted(&self, i: usize) -> bool {
        self.casing.dotted(i)
    }

    fn space_before(&self, i: usize) -> bool {
        let cur = &self.pieces[i];
        let closing = cur.kind == Tok::Punct && matches!(cur.text, "," | ")" | ";");
        if self.last_comment {
            return !closing;
        }
        let Some(prev) = self.prev.map(|p| &self.pieces[p]) else { return false };
        if closing || (prev.kind == Tok::Punct && prev.text == "(") {
            return false;
        }
        let tight = |piece: &Piece| piece.kind == Tok::Punct && TIGHT.contains(&piece.text);
        if cur.kind == Tok::Punct && cur.text == "(" {
            return match prev.kind {
                Tok::Word => cur.spaced || SPACED_BEFORE_PAREN.contains(&prev.upper.as_str()),
                Tok::Punct => cur.spaced || !tight(prev),
                _ => cur.spaced,
            };
        }
        if tight(cur) || tight(prev) {
            return cur.spaced;
        }
        // 문자열 앞에 붙여 쓴 낱말(`_utf8mb4'…'`)은 붙여 둔다.
        !(cur.kind == Tok::Text && prev.kind == Tok::Word && !cur.spaced)
    }

    fn write(&mut self, i: usize, text: &str) {
        if self.must_break {
            let indent = self.line_indent;
            self.newline(indent);
        }
        if !self.fresh && self.space_before(i) {
            self.out.push(' ');
        }
        self.out.push_str(text);
        self.fresh = false;
        self.last_comment = false;
        self.prev = Some(i);
    }

    fn emit(&mut self, i: usize) {
        let piece = &self.pieces[i];
        if self.casing.upper(i) {
            let upper = piece.upper.clone();
            self.write(i, &upper);
        } else {
            let text = piece.text;
            self.write(i, text);
        }
    }

    fn comment(&mut self, i: usize) {
        let piece = &self.pieces[i];
        let line = !piece.text.starts_with("/*");
        if (piece.own_line && !self.fresh && self.prev.is_some()) || self.must_break {
            let indent = self.line_indent;
            self.newline(indent);
        }
        if !self.fresh && (piece.spaced || line || self.last_comment) {
            self.out.push(' ');
        }
        self.out.push_str(piece.text.trim_end());
        self.fresh = false;
        self.last_comment = true;
        self.must_break = line;
    }

    /// 지금 절의 목록에 든 쉼표 수(괄호 밖, 다음 절이 시작하기 전까지).
    fn commas_ahead(&self, from: usize) -> usize {
        let (mut depth, mut cases, mut count) = (0usize, 0usize, 0usize);
        for (k, piece) in self.pieces.iter().enumerate().skip(from + 1) {
            match piece.kind {
                Tok::Punct => match piece.text {
                    "(" => depth += 1,
                    ")" if depth == 0 => break,
                    ")" => depth -= 1,
                    "," if depth == 0 => count += 1,
                    _ => {}
                },
                Tok::Word if depth == 0 => match piece.upper.as_str() {
                    "CASE" => cases += 1,
                    "END" => cases = cases.saturating_sub(1),
                    // ON DUPLICATE KEY UPDATE의 머리는 목록의 끝이 아니다.
                    "ON" if k == from => {}
                    word if cases == 0 && STOPS.contains(&word) && !self.called(k) && !self.dotted(k) => break,
                    _ => {}
                },
                _ => {}
            }
        }
        count
    }

    /// 절의 머리에 붙는 낱말(목록의 첫 항목이 아니다).
    fn is_modifier(&self, i: usize) -> bool {
        let word = self.pieces[i].upper.as_str();
        match self.frame().clause {
            Clause::Select => matches!(word, "DISTINCT" | "ALL" | "UNIQUE" | "DISTINCTROW" | "SQL_CALC_FOUND_ROWS" | "HIGH_PRIORITY" | "SQL_NO_CACHE") && !self.called(i),
            Clause::Dup => matches!(word, "DUPLICATE" | "KEY" | "UPDATE"),
            _ => false,
        }
    }

    /// 절을 시작한다: 새 줄에서 시작하고, 목록이면 항목을 한 줄에 하나씩 놓게 한다.
    fn start_clause(&mut self, i: usize, clause: Clause, list: bool, cond: bool) {
        let indent = self.frame().indent;
        self.newline(indent);
        let many = list && self.commas_ahead(i) > 0;
        let frame = self.frame_mut();
        frame.clause = clause;
        frame.list = many;
        frame.cond = cond;
        frame.between = false;
        self.pending_list = many && clause != Clause::With;
        self.emit(i);
    }

    fn word(&mut self, i: usize) {
        let piece = &self.pieces[i];
        let word = piece.upper.clone();
        let word = word.as_str();
        let prev = self.prev_word().to_string();
        let prev = prev.as_str();
        let next = self.next_word(i).to_string();
        let next = next.as_str();
        let dotted = self.dotted(i);
        let called = self.called(i);
        let oracle = self.dialect == Dialect::Oracle;
        let kind = self.frame().kind;
        let indent = self.frame().indent;
        let clause = self.frame().clause;

        if kind == FrameKind::Case && !dotted {
            match word {
                "WHEN" | "ELSE" => self.newline(indent + 1),
                "END" => {
                    self.newline(indent);
                    self.frames.pop();
                    self.write(i, "END");
                    return;
                }
                _ => {}
            }
        }
        if word == "CASE" && !dotted {
            self.emit(i);
            let indent = self.line_indent;
            self.frames.push(Frame::new(FrameKind::Case, indent));
            return;
        }
        let flow = matches!(kind, FrameKind::Top | FrameKind::Sub) && !dotted;
        if flow && self.ddl_head && kind == FrameKind::Top {
            // 머리가 끝나고 조회가 시작되는 곳(CREATE VIEW … AS SELECT).
            if word == "SELECT" || (word == "WITH" && prev == "AS") {
                self.ddl_head = false;
            } else {
                self.emit(i);
                return;
            }
        }
        if flow {
            let at_start = self.prev.is_none() || self.prev.is_some_and(|p| self.pieces[p].text == "(");
            let starter = match word {
                "SELECT" => Some((Clause::Select, true, false)),
                "FROM" if !matches!(prev, "DELETE" | "DISTINCT") => Some((Clause::From, true, false)),
                "WHERE" | "HAVING" => Some((Clause::Other, false, true)),
                "GROUP" | "ORDER" if matches!(next, "BY" | "SIBLINGS") => Some((Clause::Other, false, false)),
                "LIMIT" if !called => Some((Clause::Limit, false, false)),
                // Oracle의 OFFSET n ROWS(MySQL의 OFFSET은 LIMIT의 줄에 둔다. 이름으로 쓴 offset은 건드리지 않는다).
                "OFFSET" if oracle && matches!(self.word_after(i, 2), "ROW" | "ROWS") => Some((Clause::Other, false, false)),
                "FETCH" if matches!(next, "FIRST" | "NEXT") => Some((Clause::Other, false, false)),
                "UNION" | "INTERSECT" | "EXCEPT" => Some((Clause::Other, false, false)),
                "MINUS" if oracle => Some((Clause::Other, false, false)),
                "RETURNING" if self.dialect != Dialect::MySql => Some((Clause::Other, false, false)),
                // SQLite의 INSERT … ON CONFLICT(…) DO UPDATE SET …
                "ON" if next == "CONFLICT" => Some((Clause::Dup, false, false)),
                "VALUES" if clause != Clause::Dup && !self.merge && !(called && clause == Clause::Select) => Some((Clause::Other, true, false)),
                "SET" if !matches!(prev, "UPDATE" | "CHARACTER" | "CHAR") => Some((Clause::Other, true, false)),
                "INTO" if clause == Clause::Select => Some((Clause::Other, false, false)),
                "CONNECT" if oracle && next == "BY" => Some((Clause::Other, false, true)),
                "START" if oracle && next == "WITH" => Some((Clause::Other, false, true)),
                "FOR" if matches!(next, "UPDATE" | "SHARE") => Some((Clause::Other, false, false)),
                "LOCK" if next == "IN" => Some((Clause::Other, false, false)),
                "ON" if next == "DUPLICATE" => Some((Clause::Dup, true, false)),
                "USING" if self.merge && clause != Clause::From => Some((Clause::From, false, false)),
                "WHEN" if self.merge => Some((Clause::Other, false, false)),
                "WITH" if at_start || prev == "AS" => Some((Clause::With, true, false)),
                "UPDATE" if !matches!(prev, "FOR" | "THEN" | "KEY" | "DO") => Some((Clause::Update, false, false)),
                "DELETE" | "INSERT" | "MERGE" | "REPLACE" if !matches!(prev, "THEN" | "OR") && !called => Some((Clause::Other, false, false)),
                _ => None,
            };
            if let Some((clause, list, cond)) = starter {
                self.start_clause(i, clause, list, cond);
                return;
            }
            let joins = matches!(word, "JOIN" | "INNER" | "LEFT" | "RIGHT" | "FULL" | "CROSS" | "NATURAL" | "STRAIGHT_JOIN") && !called;
            if joins && matches!(clause, Clause::From | Clause::Update) {
                if !matches!(prev, "INNER" | "LEFT" | "RIGHT" | "FULL" | "OUTER" | "CROSS" | "NATURAL") {
                    self.newline(indent);
                }
                let frame = self.frame_mut();
                frame.cond = false;
                frame.between = false;
                frame.list = false;
                self.emit(i);
                return;
            }
            if word == "ON" && matches!(clause, Clause::From | Clause::Update) {
                let frame = self.frame_mut();
                frame.cond = true;
                frame.between = false;
                self.emit(i);
                return;
            }
        }
        // MySQL에서 DUPLICATE는 예약어가 아니지만 이 자리에서는 이름일 수 없다.
        if word == "DUPLICATE" && prev == "ON" {
            self.write(i, "DUPLICATE");
            return;
        }
        match word {
            "BETWEEN" => self.frame_mut().between = true,
            "AND" if self.frame().between => self.frame_mut().between = false,
            "AND" | "OR" if flow && self.frame().cond => self.newline(indent + 1),
            _ => {}
        }
        self.emit(i);
    }

    fn punct(&mut self, i: usize) -> Option<()> {
        match self.pieces[i].text {
            "(" => {
                let next = self.next_word(i);
                let sub = matches!(next, "SELECT" | "WITH");
                let columns = !sub && self.create_table && self.ddl_head && self.frame().kind == FrameKind::Top;
                self.emit(i);
                if sub || columns {
                    let indent = self.line_indent + 1;
                    self.frames.push(Frame::new(if sub { FrameKind::Sub } else { FrameKind::Columns }, indent));
                    self.newline(indent);
                    // 열 목록은 하나뿐이다(뒤의 괄호는 파티션 같은 옵션이다).
                    self.create_table &= sub;
                } else {
                    let indent = self.frame().indent;
                    self.frames.push(Frame::new(FrameKind::Inline, indent));
                }
            }
            ")" => {
                if self.frames.len() <= 1 {
                    return None;
                }
                let frame = self.frames.pop()?;
                match frame.kind {
                    FrameKind::Sub | FrameKind::Columns => self.newline(frame.indent.saturating_sub(1)),
                    FrameKind::Inline => {}
                    // CASE가 닫히지 않았다.
                    FrameKind::Case | FrameKind::Top => return None,
                }
                self.emit(i);
            }
            "," => {
                self.emit(i);
                let frame = self.frame();
                match frame.kind {
                    FrameKind::Top | FrameKind::Sub if frame.list => {
                        let indent = if frame.clause == Clause::With { frame.indent } else { frame.indent + 1 };
                        self.newline(indent);
                    }
                    FrameKind::Columns => {
                        let indent = frame.indent;
                        self.newline(indent);
                    }
                    _ => {}
                }
            }
            _ => self.emit(i),
        }
        Some(())
    }

    fn run(&mut self) -> Option<()> {
        for i in 0..self.pieces.len() {
            let kind = self.pieces[i].kind;
            if kind == Tok::Comment {
                self.comment(i);
                continue;
            }
            if self.pending_list && !self.is_modifier(i) {
                self.pending_list = false;
                let indent = self.frame().indent + 1;
                self.newline(indent);
            }
            match kind {
                Tok::Word => self.word(i),
                Tok::Punct => self.punct(i)?,
                _ => self.emit(i),
            }
        }
        (self.frames.len() == 1).then_some(())
    }
}

/// 문장 하나를 다시 쓴다. 괄호나 CASE의 짝이 맞지 않거나 낱말이 달라지면 None.
fn pretty(text: &str, dialect: Dialect) -> Option<String> {
    let pieces = pieces_of(text, dialect);
    let words: Vec<&str> = pieces.iter().filter(|piece| piece.kind == Tok::Word).map(|piece| piece.upper.as_str()).take(7).collect();
    let ddl = words.first() == Some(&"CREATE");
    let mut printer = Printer {
        pieces: &pieces,
        dialect,
        casing: Casing::new(&pieces, dialect),
        out: String::new(),
        line_start: 0,
        line_indent: 0,
        fresh: true,
        frames: vec![Frame::new(FrameKind::Top, 0)],
        prev: None,
        last_comment: false,
        must_break: false,
        pending_list: false,
        ddl_head: ddl,
        create_table: ddl && words.contains(&"TABLE"),
        merge: words.first() == Some(&"MERGE"),
    };
    printer.run()?;
    let out = printer.out.trim_end().to_string();
    same_tokens(text, &out, dialect).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(source: &str, dialect: Dialect) -> Vec<String> {
        split(source, dialect).into_iter().map(|s| s.text).collect()
    }

    fn one(source: &str, dialect: Dialect) -> Statement {
        let mut all = split(source, dialect);
        assert_eq!(all.len(), 1, "{source}");
        all.remove(0)
    }

    #[test]
    fn 세미콜론에서_나누고_문자열과_주석_안은_세지_않는다() {
        let source = "select 1; -- 주석; 안\nselect 'a;b', \"c;d\" from t /* x; y */ where a = 'it''s;';\n\n;;\n  select 3";
        assert_eq!(texts(source, Dialect::Oracle), ["select 1", "select 'a;b', \"c;d\" from t /* x; y */ where a = 'it''s;'", "select 3"]);
        let all = split(source, Dialect::Oracle);
        for statement in &all {
            assert_eq!(&source[statement.start..statement.end], statement.text);
        }
        assert!(split("  -- 주석뿐\n /* 이것도 */ ; ", Dialect::MySql).is_empty());
    }

    #[test]
    fn 방언마다_주석과_문자열의_규칙이_다르다() {
        // MySQL: 역슬래시로 따옴표를 쓰고, #과 "-- "가 주석이며, "…"는 문자열, `…`는 이름이다.
        assert_eq!(texts("select 'a\\';b' ; select 2 # 끝;\n; select `a;b` from t; select 5--1; select \"x;y\"", Dialect::MySql), ["select 'a\\';b'", "select 2", "select `a;b` from t", "select 5--1", "select \"x;y\""]);
        // Oracle: 역슬래시는 그냥 글자이고, q'[…]' 안에서는 따옴표도 글자다.
        assert_eq!(texts("select 'a\\' from dual; select q'[it's; ok]' from dual; select n'가;나', a#b from t", Dialect::Oracle), ["select 'a\\' from dual", "select q'[it's; ok]' from dual", "select n'가;나', a#b from t"]);
        // 닫히지 않은 문자열은 글의 끝까지다.
        assert_eq!(texts("select 'abc; select 2", Dialect::Oracle), ["select 'abc; select 2"]);
    }

    #[test]
    fn 오라클의_블록은_본문이_끝난_뒤의_세미콜론까지다() {
        let source = "BEGIN\n  IF a > 1 THEN\n    UPDATE t SET x = CASE WHEN y = 1 THEN 2 ELSE 3 END;\n  END IF;\n  FOR r IN (SELECT 1 FROM dual) LOOP\n    NULL;\n  END LOOP;\nEND;\nselect 1 from dual;";
        let all = split(source, Dialect::Oracle);
        assert_eq!(all.len(), 2);
        assert!(all[0].text.starts_with("BEGIN") && all[0].text.ends_with("END;"));
        assert_eq!((all[0].kind, all[1].kind), (Kind::Block, Kind::Query));
        assert_eq!(all[1].text, "select 1 from dual");

        // 선언부에 든 프로시저의 본문에서 끝나지 않는다.
        let source = "DECLARE\n  n NUMBER := CASE WHEN 1 = 1 THEN 1 ELSE 2 END;\n  PROCEDURE p IS BEGIN NULL; END;\nBEGIN\n  p;\nEND;\ncommit;";
        let all = split(source, Dialect::Oracle);
        assert_eq!(all.len(), 2, "{all:?}");
        assert!(all[0].text.ends_with("p;\nEND;"));
        assert_eq!(all[1].kind, Kind::Commit);

        // 이름을 붙인 END, 줄에 혼자 있는 /.
        let source = "create or replace procedure p(a number) is\n  x number;\nbegin\n  x := a / 2;\nend p;\n/\nselect 2 from dual\n/\n";
        let all = split(source, Dialect::Oracle);
        assert_eq!(all.len(), 2, "{all:?}");
        assert!(all[0].text.ends_with("end p;"));
        assert_eq!(all[0].kind, Kind::Ddl);
        assert_eq!(all[1].text, "select 2 from dual");
    }

    #[test]
    fn 오라클의_패키지는_슬래시까지이고_클라이언트_명령은_건너뛴다() {
        let source = "SET SERVEROUTPUT ON\ncreate package body pk as\n  procedure a is begin null; end;\n  procedure b is begin null; end;\nend pk;\n/\nshow errors\nexec pk.a(1, 'x');\nexecute pk.b\nselect 1 from dual;\nset transaction read only;";
        let all = split(source, Dialect::Oracle);
        assert_eq!(all.iter().map(|s| s.kind).collect::<Vec<_>>(), [Kind::Ddl, Kind::Call, Kind::Call, Kind::Query, Kind::Session], "{all:?}");
        assert!(all[0].text.ends_with("end pk;"));
        assert_eq!(all[1].text, "exec pk.a(1, 'x')");
        assert_eq!(all[2].text, "execute pk.b");
        assert_eq!(all[4].text, "set transaction read only");
    }

    #[test]
    fn mysql은_delimiter로_끝_표시를_바꾼다() {
        let source = "select 1;\nDELIMITER $$\ncreate procedure p()\nbegin\n  select 1;\n  select 2;\nend$$\nselect 3 $$\nDELIMITER ;\nselect 4;";
        let all = texts(source, Dialect::MySql);
        assert_eq!(all, ["select 1", "create procedure p()\nbegin\n  select 1;\n  select 2;\nend", "select 3", "select 4"]);
        assert_eq!(texts("delimiter //\nselect 1//\nselect 2 //\n", Dialect::MySql), ["select 1", "select 2"]);
    }

    #[test]
    fn 문장의_종류를_가린다() {
        let kind = |text: &str, dialect| one(text, dialect).kind;
        for (text, expected) in [
            ("select 1 from dual", Kind::Query),
            ("  /* 머리 주석 */ (select 1 from dual) union (select 2 from dual)", Kind::Query),
            ("with a as (select 1 from dual) select * from a", Kind::Query),
            ("insert into t values (1)", Kind::Dml),
            ("merge into t using s on (t.id = s.id) when matched then update set a = 1", Kind::Dml),
            ("create table t (a number)", Kind::Ddl),
            ("alter table t add (b number)", Kind::Ddl),
            ("alter session set nls_date_format = 'YYYY'", Kind::Session),
            ("truncate table t", Kind::Ddl),
            ("grant select on t to u", Kind::Ddl),
            ("comment on table t is '고객'", Kind::Ddl),
            ("commit", Kind::Commit),
            ("rollback", Kind::Rollback),
            ("rollback to savepoint a", Kind::Other),
            ("call p(1)", Kind::Call),
            ("lock table t in exclusive mode", Kind::Other),
            ("explain plan for select 1 from dual", Kind::Other),
        ] {
            assert_eq!(kind(text, Dialect::Oracle), expected, "{text}");
        }
        for (text, expected) in [
            ("show tables", Kind::Query),
            ("desc t", Kind::Query),
            ("explain select 1", Kind::Query),
            ("explain analyze delete from t", Kind::Dml),
            ("with a as (select 1) delete from t where id in (select * from a)", Kind::Dml),
            ("replace into t values (1)", Kind::Dml),
            ("use shop", Kind::Session),
            ("set autocommit = 1", Kind::Session),
            ("begin", Kind::Other),
            ("start transaction", Kind::Other),
            ("drop table if exists t", Kind::Ddl),
        ] {
            assert_eq!(kind(text, Dialect::MySql), expected, "{text}");
        }
    }

    #[test]
    fn 위험한_문장을_알아본다() {
        let risk = |text: &str, dialect| one(text, dialect).risk(dialect);
        assert_eq!(risk("delete from t", Dialect::Oracle), Some(Risk::NoWhere));
        assert_eq!(risk("update t set a = (select max(b) from s where s.id = 1)", Dialect::Oracle), Some(Risk::NoWhere));
        assert_eq!(risk("update t set a = 1 -- where id = 1", Dialect::Oracle), Some(Risk::NoWhere));
        assert_eq!(risk("update t set a = 'where' ", Dialect::MySql), Some(Risk::NoWhere));
        assert_eq!(risk("with x as (select 1) delete from t", Dialect::MySql), Some(Risk::NoWhere));
        assert_eq!(risk("delete from t where id = 1", Dialect::Oracle), None);
        assert_eq!(risk("update t set a = 1 where id in (select id from s)", Dialect::MySql), None);
        assert_eq!(risk("insert into t select * from s", Dialect::Oracle), None);
        assert_eq!(risk("drop table t", Dialect::Oracle), Some(Risk::Drop));
        assert_eq!(risk("DROP DATABASE shop", Dialect::MySql), Some(Risk::Drop));
        assert_eq!(risk("truncate table t", Dialect::MySql), Some(Risk::Truncate));
        assert_eq!(risk("select * from t", Dialect::MySql), None);
        assert_eq!(risk("create table drop_log (a int)", Dialect::MySql), None);
    }

    #[test]
    fn 읽기_전용에서_되는_문장과_트랜잭션을_여닫는_문장을_가린다() {
        let ok = |text: &str, dialect| one(text, dialect).read_only_ok(dialect);
        for text in ["select 1 from dual", "with a as (select 1 from dual) select * from a", "alter session set current_schema = hr", "commit", "rollback", "set transaction read only"] {
            assert!(ok(text, Dialect::Oracle), "{text}");
        }
        for text in ["select * from t for update", "insert into t values (1)", "begin null; end;", "call p()", "create table t (a number)", "explain plan for select 1 from dual", "lock table t in share mode"] {
            assert!(!ok(text, Dialect::Oracle), "{text}");
        }
        for text in ["select 1", "show tables", "desc t", "use shop", "set names utf8mb4", "set @a = 1", "start transaction", "explain select 1"] {
            assert!(ok(text, Dialect::MySql), "{text}");
        }
        for text in ["select * from t into outfile '/tmp/x'", "select * from t lock in share mode", "set global max_connections = 1", "set @@global.sql_mode = ''", "set password = 'x'", "delete from t", "do sleep(1)"] {
            assert!(!ok(text, Dialect::MySql), "{text}");
        }

        let flow = |text: &str, dialect| {
            let statement = one(text, dialect);
            (statement.ends_transaction(dialect), statement.opens_transaction(dialect))
        };
        assert_eq!(flow("insert into t values (1)", Dialect::Oracle), (false, true));
        assert_eq!(flow("select * from t", Dialect::Oracle), (false, false));
        assert_eq!(flow("select * from t for update nowait", Dialect::Oracle), (false, true));
        assert_eq!(flow("commit", Dialect::Oracle), (true, false));
        assert_eq!(flow("create index i on t (a)", Dialect::Oracle), (true, false));
        assert_eq!(flow("begin p; end;", Dialect::Oracle), (false, true));
        assert_eq!(flow("start transaction", Dialect::MySql), (true, false));
        assert_eq!(flow("rollback to savepoint a", Dialect::MySql), (false, false));
        assert_eq!(flow("call p()", Dialect::MySql), (false, true));
        // MySQL에서 사용자 함수를 부르는 조회·SET은 함수 안에서 데이터를 바꿀 수 있다. 내장 함수와 테이블 이름 뒤 괄호는 아니다.
        for text in ["select add_order(1, 100)", "set @id = add_order(1, 100)", "select shop.add_order(1)", "select `add order`(1)", "SELECT a FROM t WHERE f(a) > 0"] {
            assert_eq!(flow(text, Dialect::MySql), (false, true), "{text}");
        }
        for text in [
            "select count(*), max(a), date_format(now(), '%Y'), ifnull(b, 0) from t",
            "select * from t where id in (1, 2) and exists (select 1 from u)",
            "select cast(a as decimal(10, 2)), concat(b, 'x') from t",
            "set @a = 1",
            "set names utf8mb4",
        ] {
            assert_eq!(flow(text, Dialect::MySql), (false, false), "{text}");
        }
        // Oracle은 조회 안의 함수가 데이터를 바꾸지 못한다(ORA-14551). 열린 트랜잭션은 서버에 직접 묻는다.
        assert_eq!(flow("select add_order(1) from dual", Dialect::Oracle), (false, false));
    }

    #[test]
    fn 커서가_놓인_문장을_찾는다() {
        let source = "select 1;\n\nselect 2;  \n\n\nselect 3";
        let all = split(source, Dialect::MySql);
        let at = |offset: usize| statement_at(&all, source, offset);
        assert_eq!(at(0), Some(0));
        assert_eq!(at(8), Some(0)); // 문장의 끝
        assert_eq!(at(9), Some(0)); // 같은 줄의 ; 뒤
        assert_eq!(at(10), Some(1)); // 빈 줄: 뒤 문장
        assert_eq!(at(14), Some(1));
        assert_eq!(at(22), Some(1)); // 같은 줄의 공백
        assert_eq!(at(24), Some(2));
        assert_eq!(at(source.len()), Some(2));
        assert_eq!(statement_at(&all, "select 1;\n\n", 11).map(|_| ()), Some(()));
        assert_eq!(statement_at(&[], "", 0), None);
        // 끝에 빈 줄만 남았으면 마지막 문장이다.
        let source = "select 1;\n\n\n";
        let all = split(source, Dialect::MySql);
        assert_eq!(statement_at(&all, source, source.len()), Some(0));
    }

    #[test]
    fn 화면의_글자_자리와_바이트_자리를_오간다() {
        let source = "가a😀b";
        assert_eq!(utf16_to_byte(source, 0), 0);
        assert_eq!(utf16_to_byte(source, 1), 3);
        assert_eq!(utf16_to_byte(source, 2), 4);
        assert_eq!(utf16_to_byte(source, 4), 8); // 이모지는 두 단위다
        assert_eq!(utf16_to_byte(source, 3), 8); // 이모지의 가운데는 그 뒤로 본다
        assert_eq!(utf16_to_byte(source, 99), source.len());
        assert_eq!(byte_to_utf16(source, 3), 1);
        assert_eq!(byte_to_utf16(source, 8), 4);
        assert_eq!(byte_to_utf16(source, 5), 2); // 글자의 가운데는 그 앞으로 본다
        assert_eq!(byte_to_utf16(source, 99), 5);
    }

    #[test]
    fn 자리를_이어서_세도_처음부터_센_것과_같다() {
        let source = "가😀a\r\n\r\nselect '한글😀';\n\t-- 끝 👨‍👩‍👧\r\n;x\n";
        let mut places = Places::new(source);
        let ahead: Vec<usize> = (0..=source.len() + 2).collect();
        // 차례대로, 건너뛰며, 되돌아가며(글자의 가운데와 글 밖의 자리도 든다).
        for at in ahead.iter().copied().chain(ahead.iter().copied().step_by(7)).chain(ahead.iter().rev().copied()) {
            let whole = byte_to_utf16(source, at);
            let line = source[..utf16_to_byte(source, whole)].matches('\n').count() + 1;
            assert_eq!(places.at(at), (whole, line), "{at}");
        }
        // 문장마다의 자리도 예전 계산과 같다.
        let many = "select '가😀' from dual;\r\n-- 주석 🙂\r\nupdate t set a = 1\n where b = '\n';\n".repeat(40);
        for dialect in [Dialect::Oracle, Dialect::MySql, Dialect::Sqlite] {
            let mut places = Places::new(&many);
            let statements = split(&many, dialect);
            assert_eq!(statements.len(), 80);
            for one in &statements {
                assert_eq!(places.at(one.start), (byte_to_utf16(&many, one.start), many[..one.start].matches('\n').count() + 1));
                assert_eq!(places.at(one.end).0, byte_to_utf16(&many, one.end));
            }
        }
    }

    #[test]
    fn 예약어_목록과_이름_따옴표() {
        for dialect in [Dialect::Oracle, Dialect::MySql] {
            let words = keywords(dialect);
            assert!(words.windows(2).all(|pair| pair[0] < pair[1]), "차례대로, 겹치지 않게");
            assert!(words.iter().all(|word| *word == word.to_ascii_uppercase()));
            assert!(words.contains(&"SELECT") && words.contains(&"WHERE"));
        }
        assert!(keywords(Dialect::Oracle).contains(&"VARCHAR2") && !keywords(Dialect::MySql).contains(&"VARCHAR2"));
        assert_eq!(quote_name("주문 내역", Dialect::Oracle), "\"주문 내역\"");
        assert_eq!(quote_name("a`b", Dialect::MySql), "`a``b`");
    }

    #[test]
    fn 조회를_절마다_줄을_바꿔_쓴다() {
        let source = "select a.id, a.name as nm, count(*) cnt from customers a left outer join orders o on o.customer_id = a.id and o.paid = 1 where a.grade in (1, 2) and (a.name like '김%' or a.email is null) and a.joined between date '2024-01-01' and sysdate group by a.id, a.name having count(*) > 1 order by cnt desc, a.id";
        let expected = "SELECT\n    a.id,\n    a.name AS nm,\n    COUNT(*) cnt\nFROM customers a\nLEFT OUTER JOIN orders o ON o.customer_id = a.id\n    AND o.paid = 1\nWHERE a.grade IN (1, 2)\n    AND (a.name LIKE '김%' OR a.email IS NULL)\n    AND a.joined BETWEEN DATE '2024-01-01' AND SYSDATE\nGROUP BY a.id, a.name\nHAVING COUNT(*) > 1\nORDER BY cnt DESC, a.id";
        assert_eq!(format(source, Dialect::Oracle), expected);
        // 다시 써도 그대로다.
        assert_eq!(format(expected, Dialect::Oracle), expected);
        // 항목이 하나면 같은 줄에 둔다.
        assert_eq!(format("select * from t where id=1;", Dialect::MySql), "SELECT *\nFROM t\nWHERE id = 1;");
    }

    #[test]
    fn 괄호_안의_조회와_case는_들여_쓴다() {
        let source = "select id, case when grade = 1 then 'A' when grade = 2 then 'B' else 'C' end as g from (select * from customers where id in (select customer_id from orders)) c where exists (select 1 from dual)";
        let expected = "SELECT\n    id,\n    CASE\n        WHEN grade = 1 THEN 'A'\n        WHEN grade = 2 THEN 'B'\n        ELSE 'C'\n    END AS g\nFROM (\n    SELECT *\n    FROM customers\n    WHERE id IN (\n        SELECT customer_id\n        FROM orders\n    )\n) c\nWHERE EXISTS (\n    SELECT 1\n    FROM dual\n)";
        assert_eq!(format(source, Dialect::Oracle), expected);
        assert_eq!(format(expected, Dialect::Oracle), expected);

        let source = "with a as (select 1 x from dual), b as (select 2 y from dual) select * from a, b union all select 3, 4 from dual";
        let expected = "WITH a AS (\n    SELECT 1 x\n    FROM dual\n),\nb AS (\n    SELECT 2 y\n    FROM dual\n)\nSELECT *\nFROM\n    a,\n    b\nUNION ALL\nSELECT\n    3,\n    4\nFROM dual";
        assert_eq!(format(source, Dialect::Oracle), expected);
    }

    #[test]
    fn 바꾸는_문장과_테이블_만들기를_다시_쓴다() {
        assert_eq!(format("update t set a=1,b = b+1 where id = 3", Dialect::MySql), "UPDATE t\nSET\n    a = 1,\n    b = b+1\nWHERE id = 3");
        assert_eq!(format("delete from t where a = 1 and b = 2", Dialect::MySql), "DELETE FROM t\nWHERE a = 1\n    AND b = 2");
        assert_eq!(
            format("insert into t (a, b) values (1, 'x'), (2, 'y') on duplicate key update b = values(b), a = a", Dialect::MySql),
            "INSERT INTO t (a, b)\nVALUES\n    (1, 'x'),\n    (2, 'y')\nON DUPLICATE KEY UPDATE\n    b = VALUES(b),\n    a = a"
        );
        assert_eq!(format("insert into t (a) select a from s where a > 1", Dialect::Oracle), "INSERT INTO t (a)\nSELECT a\nFROM s\nWHERE a > 1");
        assert_eq!(
            format("merge into t using s on (t.id = s.id) when matched then update set t.a = s.a when not matched then insert (id, a) values (s.id, s.a)", Dialect::Oracle),
            "MERGE INTO t\nUSING s ON (t.id = s.id)\nWHEN MATCHED THEN UPDATE SET t.a = s.a\nWHEN NOT MATCHED THEN INSERT (id, a) VALUES (s.id, s.a)"
        );
        assert_eq!(
            format("create table t (id number(10) primary key, name varchar2(100) default 'x' not null, constraint c check (id in (1, 2)))", Dialect::Oracle),
            "CREATE TABLE t (\n    id NUMBER(10) PRIMARY KEY,\n    name VARCHAR2(100) DEFAULT 'x' NOT NULL,\n    CONSTRAINT c CHECK (id IN (1, 2))\n)"
        );
        assert_eq!(format("create or replace view v as select a, b from t", Dialect::Oracle), "CREATE OR REPLACE VIEW v AS\nSELECT\n    a,\n    b\nFROM t");
    }

    #[test]
    fn 포맷은_낱말을_바꾸지_않는다() {
        // MySQL: 함수 이름과 괄호 사이를 띄우지 않고, 이름으로 쓴 낱말(offset 열, view 테이블)의 대소문자를 그대로 둔다.
        assert_eq!(format("select count(*), left(name, 2), t.end, offset from view where x = -1 limit 5 offset 2", Dialect::MySql), "SELECT\n    COUNT(*),\n    LEFT(name, 2),\n    t.end,\n    offset\nFROM view\nWHERE x = -1\nLIMIT 5 OFFSET 2");
        // 문자열·따옴표 이름·주석·힌트·바인드 변수는 그대로다.
        let source = "select /*+ index(t ix) */ \"Mixed\", 'select  from', :id, q'[a  b]' from t -- 끝 주석\nwhere a = :b";
        assert_eq!(format(source, Dialect::Oracle), "SELECT /*+ index(t ix) */\n    \"Mixed\",\n    'select  from',\n    :id,\n    q'[a  b]'\nFROM t -- 끝 주석\nWHERE a = :b");
        // Oracle의 바깥 조인 표시와 MySQL의 JSON 연산자, 문자 집합을 붙인 문자열.
        assert_eq!(format("select a from t, s where t.id = s.id(+)", Dialect::Oracle), "SELECT a\nFROM\n    t,\n    s\nWHERE t.id = s.id(+)");
        assert_eq!(format("select note->>'$.k', _utf8mb4'가', x'1F' from t", Dialect::MySql), "SELECT\n    note->>'$.k',\n    _utf8mb4'가',\n    x'1F'\nFROM t");
        // 어떤 글이든 낱말은 같아야 한다.
        for (source, dialect) in [
            ("select a,b from t where a between 1 and 2 and c = 3 or d in (select 1 from dual where x = 1 and y = 2)", Dialect::Oracle),
            ("select case when a then case when b then 1 else 2 end else 3 end, (select max(x) from s) m from t for update", Dialect::Oracle),
            ("select 1 from dual connect by level <= 10 start with a is null", Dialect::Oracle),
            ("select `from`, `a b` from `select` where a regexp '^x' group by 1 with rollup limit 1, 2", Dialect::MySql),
            ("select ((1)), (( select 2 )) from dual where (a) = ((b))", Dialect::MySql),
            ("update a join b on a.id = b.id set a.x = b.x where b.y is not null", Dialect::MySql),
        ] {
            let out = format(source, dialect);
            assert!(same_tokens(source, &out, dialect), "{out}");
            assert_ne!(out, source, "다시 쓰지 못했다: {source}");
            assert_eq!(format(&out, dialect), out, "다시 쓰면 달라진다:\n{out}");
        }
    }

    #[test]
    fn 다시_쓰지_않는_것은_줄을_그대로_둔다() {
        // PL/SQL 블록, 그 밖의 문장은 줄과 띄어쓰기를 그대로 두고 낱말의 대소문자만 바꾼다. 문장 사이의 주석과 끝 표시는 그대로다.
        let source = "-- 머리 주석\nselect 1 from dual;\n\n\n\n/* 설명 */\nbegin\n  null;   -- 그대로\nend;\n/\nalter session set nls_date_format = 'YYYY';\nselect 2 from dual";
        assert_eq!(format(source, Dialect::Oracle), "-- 머리 주석\nSELECT 1\nFROM dual;\n\n/* 설명 */\nBEGIN\n  NULL;   -- 그대로\nEND;\n/\nALTER SESSION SET nls_date_format = 'YYYY';\nSELECT 2\nFROM dual");
        let source = "DELIMITER $$\ncreate procedure p()\nbegin\n  select 1;\nend$$\nDELIMITER ;\nselect  1;\n";
        assert_eq!(format(source, Dialect::MySql), "DELIMITER $$\ncreate procedure p()\nbegin\n  select 1;\nend$$\nDELIMITER ;\nSELECT 1;\n");
        // 짝이 맞지 않는 괄호나 닫히지 않은 CASE는 건드리지 않는다.
        for source in ["select (a from t", "select a) from t", "select case when a then b from t"] {
            assert_eq!(format(source, Dialect::Oracle), source);
        }
        assert_eq!(format("", Dialect::Oracle), "");
        assert_eq!(format("  \n-- 주석만\n", Dialect::MySql), "-- 주석만\n");
    }

    #[test]
    fn mysql의_실행_주석은_속을_코드로_본다() {
        let my = Dialect::MySql;
        // 서버는 /*! … */ 안을 실행한다: 종류·읽기 전용·잠금 판정이 속을 봐야 한다.
        let hidden = one("EXPLAIN /*! ANALYZE */ DELETE FROM t", my);
        assert_eq!(hidden.kind, Kind::Dml);
        assert_eq!(hidden.risk(my), Some(Risk::NoWhere));
        assert!(!hidden.read_only_ok(my));
        let file = one("SELECT 1 /*!INTO OUTFILE '/tmp/x' */", my);
        assert_eq!(file.text, "SELECT 1 /*!INTO OUTFILE '/tmp/x' */");
        assert!(!file.read_only_ok(my));
        assert!(one("SELECT * FROM t /*!50000 FOR UPDATE */", my).locks(my));
        // 주석만으로 된 문장(mysqldump의 머리)도 버리지 않는다.
        assert_eq!(texts("/*!40101 SET NAMES utf8mb4 */;\n/*!40014 SET FOREIGN_KEY_CHECKS=0 */;\nselect 1;", my), ["/*!40101 SET NAMES utf8mb4 */", "/*!40014 SET FOREIGN_KEY_CHECKS=0 */", "select 1"]);
        assert_eq!(one("/*!40101 SET NAMES utf8mb4 */", my).kind, Kind::Session);
        // 보통 주석과 힌트는 그대로 주석이다. Oracle에는 실행 주석이 없다.
        assert_eq!(one("select /*+ INDEX(t) */ 1 /* DELETE FROM t */", my).kind, Kind::Query);
        assert!(one("select 1 /*! FOR UPDATE */ from dual", Dialect::Oracle).read_only_ok(Dialect::Oracle));
        // 실행 주석이 든 문장은 포맷하지 않는다.
        assert_eq!(format("select  a from t /*!50000 for update */", my), "select  a from t /*!50000 for update */");
    }

    #[test]
    fn mysql의_describe_analyze는_실행으로_본다() {
        let my = Dialect::MySql;
        for source in ["DESC ANALYZE DELETE t FROM t JOIN u ON u.id = t.id", "DESCRIBE ANALYZE UPDATE t SET a = 1", "EXPLAIN ANALYZE DELETE FROM t"] {
            let statement = one(source, my);
            assert_eq!(statement.kind, Kind::Dml, "{source}");
            assert_eq!(statement.risk(my), Some(Risk::NoWhere), "{source}");
            assert!(!statement.read_only_ok(my), "{source}");
            assert!(statement.opens_transaction(my), "{source}");
        }
        for source in ["DESC t", "DESCRIBE t", "DESC ANALYZE SELECT * FROM t", "EXPLAIN DELETE FROM t"] {
            assert_eq!(one(source, my).kind, Kind::Query, "{source}");
        }
    }

    #[test]
    fn 읽기_전용의_서버_쪽_보호를_푸는_문장은_막는다() {
        let my = Dialect::MySql;
        for source in [
            "SET SESSION TRANSACTION READ WRITE",
            "SET TRANSACTION READ WRITE",
            "START TRANSACTION READ WRITE",
            "SET transaction_read_only = 0",
            "SET @@session.tx_read_only = OFF",
            "SET DEFAULT ROLE ALL TO u",
            "START REPLICA",
        ] {
            assert!(!one(source, my).read_only_ok(my), "{source}");
        }
        for source in ["START TRANSACTION", "START TRANSACTION READ ONLY", "BEGIN", "SET TRANSACTION ISOLATION LEVEL READ COMMITTED", "SET NAMES utf8mb4", "USE shop", "SET @a = 1"] {
            assert!(one(source, my).read_only_ok(my), "{source}");
        }
        assert!(!one("SET TRANSACTION READ WRITE", Dialect::Oracle).read_only_ok(Dialect::Oracle));
        assert!(one("SET TRANSACTION READ ONLY", Dialect::Oracle).read_only_ok(Dialect::Oracle));
        // 괄호 안의 FOR UPDATE도 잠금이다.
        for source in ["SELECT * FROM t WHERE id IN (SELECT id FROM u FOR UPDATE)", "(SELECT * FROM t FOR SHARE)"] {
            let statement = one(source, my);
            assert!(statement.locks(my) && statement.opens_transaction(my) && !statement.read_only_ok(my), "{source}");
        }
    }

    #[test]
    fn mysql의_unlock은_트랜잭션을_끝낸_것으로_보지_않는다() {
        let my = Dialect::MySql;
        assert!(!one("UNLOCK TABLES", my).ends_transaction(my));
        assert!(!one("LOCK INSTANCE FOR BACKUP", my).ends_transaction(my));
        assert!(!one("START REPLICA", my).ends_transaction(my));
        assert!(one("LOCK TABLES t WRITE", my).ends_transaction(my));
        assert!(one("START TRANSACTION", my).ends_transaction(my));
        assert!(one("BEGIN", my).ends_transaction(my));
    }

    #[test]
    fn 오라클의_prompt_줄에_든_따옴표가_뒤_문장을_삼키지_않는다() {
        let ora = Dialect::Oracle;
        assert_eq!(texts("PROMPT Don't run\nSELECT 1 FROM dual;\nDELETE FROM t WHERE id = 1;", ora), ["SELECT 1 FROM dual", "DELETE FROM t WHERE id = 1"]);
        assert_eq!(texts("REM it's a note\nUPDATE t SET a = 'x' WHERE id = 1;", ora), ["UPDATE t SET a = 'x' WHERE id = 1"]);
        assert_eq!(texts("REM /* 열기만 한 주석\nSELECT 2 FROM dual;", ora), ["SELECT 2 FROM dual"]);
        assert_eq!(texts("PROMPT 'ok'\nSET DEFINE OFF\nSELECT 3 FROM dual", ora), ["SELECT 3 FROM dual"]);
        // 문장 가운데의 SET 줄은 명령이 아니다.
        assert_eq!(texts("UPDATE t\nSET a = 'it''s'\nWHERE id = 1;", ora).len(), 1);
    }

    #[test]
    fn 데이터를_지우는_alter도_위험하다() {
        for dialect in [Dialect::Oracle, Dialect::MySql] {
            assert_eq!(one("ALTER TABLE t DROP COLUMN a", dialect).risk(dialect), Some(Risk::Drop));
            assert_eq!(one("ALTER TABLE t DROP PARTITION p1", dialect).risk(dialect), Some(Risk::Drop));
            assert_eq!(one("ALTER TABLE t TRUNCATE PARTITION p1", dialect).risk(dialect), Some(Risk::Truncate));
            assert_eq!(one("ALTER TABLE t ADD (b NUMBER)", dialect).risk(dialect), None);
        }
        assert_eq!(one("PURGE RECYCLEBIN", Dialect::Oracle).risk(Dialect::Oracle), Some(Risk::Drop));
    }

    #[test]
    fn mysql의_프로시저는_delimiter가_없어도_본문에서_잘리지_않는다() {
        let my = Dialect::MySql;
        let source = "CREATE PROCEDURE p() BEGIN INSERT INTO log VALUES (1); DELETE FROM t WHERE id = 2; END;\nselect 1;";
        let all = split(source, my);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].text, "CREATE PROCEDURE p() BEGIN INSERT INTO log VALUES (1); DELETE FROM t WHERE id = 2; END");
        assert_eq!((all[0].kind, all[1].text.as_str()), (Kind::Ddl, "select 1"));
        // IF·LOOP·CASE가 든 본문, 정의한 사람을 적은 머리.
        let source = "create definer=`root`@`localhost` trigger tr before insert on t for each row\nbegin\n  if new.a is null then set new.a = 1; end if;\n  case new.b when 1 then set new.c = 2; else set new.c = 3; end case;\n  set new.d = case when new.e > 0 then 1 else 0 end;\n  while new.a < 3 do set new.a = new.a + 1; end while;\nend;\nselect 2";
        let all = split(source, my);
        assert_eq!(all.len(), 2, "{all:?}");
        assert!(all[0].text.ends_with("end") && all[1].text == "select 2");
        // 본문이 문장 하나면 첫 `;`에서 끝난다. 테이블 만들기는 프로시저가 아니다.
        assert_eq!(texts("CREATE PROCEDURE p() DELETE FROM t; select 1", my), ["CREATE PROCEDURE p() DELETE FROM t", "select 1"]);
        assert_eq!(texts("CREATE TABLE event (begin DATETIME); select 1", my), ["CREATE TABLE event (begin DATETIME)", "select 1"]);
        // 정의한 사람을 함수로 적은 머리, 이름으로 쓴 end(열 이름)·점으로 이은 이름.
        assert_eq!(texts("CREATE DEFINER=CURRENT_USER() PROCEDURE p() BEGIN SELECT 1; DELETE FROM t WHERE id=1; END;\nselect 9", my).len(), 2);
        assert_eq!(texts("CREATE PROCEDURE p() BEGIN SELECT end FROM t; DELETE FROM t; END; SELECT 9;", my), ["CREATE PROCEDURE p() BEGIN SELECT end FROM t; DELETE FROM t; END", "SELECT 9"]);
        assert_eq!(texts("CREATE EVENT e ON SCHEDULE EVERY 1 DAY DO BEGIN UPDATE ev SET ev.end = NOW(), x = t.case WHERE start < end; DELETE FROM t; END; SELECT 9", my).len(), 2);
        assert_eq!(texts("CREATE PROCEDURE p() BEGIN lp: LOOP IF a THEN LEAVE lp; END IF; BEGIN END; END LOOP lp; END; SELECT 9", my).len(), 2);
        assert_eq!(texts("BEGIN; update t set a = 1; COMMIT", my).len(), 3);
        // 라벨에 붙여 쓴 BEGIN·LOOP. 라벨 앞뒤를 띄운 것과 똑같이 나뉜다.
        for label in ["main:BEGIN", "main: BEGIN", "main :BEGIN", "main : BEGIN"] {
            let source = format!("CREATE PROCEDURE p()\n{label}\n DECLARE n INT;\n lp:LOOP LEAVE lp; END LOOP lp;\n DELETE FROM log WHERE id = 1;\n BEGIN END;\nEND main;\nselect 9;");
            let all = split(&source, my);
            assert_eq!(all.len(), 2, "{label}: {all:?}");
            assert!(all[0].text.ends_with("END main") && all[1].text == "select 9");
        }
        assert_eq!(texts("CREATE PROCEDURE p() a:BEGIN END; select 9", my).len(), 2);
        // BEGIN 없이 IF·LOOP·WHILE·REPEAT·CASE 하나로 된 본문.
        for body in [
            "IF NEW.a IS NULL THEN SET NEW.a = 1; END IF",
            "IF (NEW.a > 1) THEN SET NEW.a = IF(NEW.b, 1, 2); ELSEIF NEW.a = 0 THEN SET NEW.a = 5; ELSE IF NEW.c THEN SET NEW.c = 0; END IF; END IF",
            "IF NOT EXISTS (SELECT 1 FROM s WHERE id = NEW.id) THEN DELETE FROM u WHERE id = 1; DELETE FROM v WHERE id = 2; END IF",
            "IF a THEN BEGIN IF b THEN SELECT 1; END IF; DROP TABLE IF EXISTS x; END; END IF",
            "IF a THEN CASE b WHEN 1 THEN IF c THEN SELECT 1; END IF; ELSE SELECT 2; END CASE; END IF",
            "lp:LOOP SET n = n + 1; IF n > 3 THEN LEAVE lp; END IF; END LOOP lp",
            "WHILE n < 3 DO SET n = n + 1; END WHILE",
            "REPEAT SET n = n + 1; SET s = REPEAT('x', 3); UNTIL n > 3 END REPEAT",
            "CASE a WHEN 1 THEN DELETE FROM u WHERE id = 1; ELSE DELETE FROM v WHERE id = 2; END CASE",
        ] {
            for head in ["CREATE TRIGGER tr BEFORE INSERT ON t FOR EACH ROW", "CREATE PROCEDURE IF NOT EXISTS p(a INT)", "CREATE EVENT IF NOT EXISTS e ON SCHEDULE EVERY 1 DAY DO"] {
                let source = format!("{head} {body};\nselect 9;");
                assert_eq!(texts(&source, my), [format!("{head} {body}"), "select 9".to_string()]);
            }
        }
        // 문장이 아닌 IF·REPEAT(함수, IF EXISTS)에서는 첫 `;`에서 끝난다.
        for body in ["SELECT IF(a, (b), c), REPEAT('x', 3)", "UPDATE t SET a = IF(b, 1, 2) WHERE id = 1", "DROP TABLE IF EXISTS x", "CREATE TABLE IF NOT EXISTS x (a INT)", "DO IF(a, SLEEP(1), 0)"] {
            assert_eq!(texts(&format!("CREATE PROCEDURE p() {body}; select 9"), my), [format!("CREATE PROCEDURE p() {body}"), "select 9".to_string()]);
        }
        // DELIMITER를 쓴 글은 전과 같다.
        assert_eq!(texts("DELIMITER $$\ncreate trigger tr before insert on t for each row if new.a then set new.a = 1; end if$$\nDELIMITER ;\nselect 1;", my), ["create trigger tr before insert on t for each row if new.a then set new.a = 1; end if", "select 1"]);
        // 프로시저 밖의 바인드 변수는 한 낱말 그대로다.
        assert_eq!(format("select a from t where b between :begin and :end", my), "SELECT a\nFROM t\nWHERE b BETWEEN :begin AND :end");
        assert_eq!(texts("DELIMITER //\ncreate procedure p() begin select 1; end//\nDELIMITER ;\nselect 1;", my), ["create procedure p() begin select 1; end", "select 1"]);
    }

    #[test]
    fn 오라클의_with_function과_본문_없는_선언() {
        let ora = Dialect::Oracle;
        let all = split("WITH FUNCTION f RETURN NUMBER IS BEGIN RETURN 1; END;\nSELECT f FROM dual\n/\nselect 2 from dual", ora);
        assert_eq!(all.len(), 2, "{all:?}");
        assert!(all[0].text.ends_with("SELECT f FROM dual") && all[0].kind == Kind::Query);
        // 끝의 `;`은 뗀다(SQL 문장이라 서버가 받지 않는다).
        assert!(one("WITH FUNCTION f RETURN NUMBER IS BEGIN RETURN 1; END;\nSELECT f FROM dual;\n/", ora).text.ends_with("FROM dual"));
        // 미리 선언한 함수가 있어도 블록은 제 END에서 끝난다.
        let source = "DECLARE\n  FUNCTION f RETURN NUMBER;\n  FUNCTION f RETURN NUMBER IS BEGIN RETURN 1; END;\nBEGIN\n  NULL;\nEND;\nSELECT 1 FROM dual;\nDELETE FROM t WHERE id = 1;";
        let all = split(source, ora);
        assert_eq!(all.len(), 3, "{all:?}");
        assert!(all[0].text.ends_with("END;") && all[0].kind == Kind::Block);
        // 자바·C를 부르는 선언에는 BEGIN … END가 없다.
        let all = split("CREATE FUNCTION f RETURN NUMBER AS LANGUAGE JAVA NAME 'A.b() return int';\nSELECT 1 FROM dual;", ora);
        assert_eq!(all.len(), 2, "{all:?}");
        assert!(all[0].text.ends_with("return int';"));
        // 보통의 프로시저·함수는 전과 같다.
        let all = split("CREATE OR REPLACE PROCEDURE p AS\n  PROCEDURE q IS BEGIN NULL; END;\nBEGIN\n  q;\nEND;\n/\nselect 1 from dual", ora);
        assert_eq!(all.len(), 2, "{all:?}");
    }

    #[test]
    fn 포맷은_문장_나누기를_바꾸지_않고_두_번_돌려도_같다() {
        // 줄 가운데 있던 SET·DELIMITER가 줄 처음으로 가면 명령 줄이 된다: 그런 글은 그대로 둔다.
        let source = "select 1 from dual; SET SERVEROUTPUT ON";
        assert_eq!(format(source, Dialect::Oracle), source);
        let source = "SELECT 1 FROM t; DELIMITER //";
        assert_eq!(format(source, Dialect::MySql), source);
        for (source, dialect) in [("select distinct(a) from t", Dialect::MySql), ("select distinct (a), b from t", Dialect::Oracle), ("select distinct a, b from t", Dialect::MySql)] {
            let once = format(source, dialect);
            assert_eq!(format(&once, dialect), once, "{source}");
        }
        // 본문에 CREATE TABLE이 든 프로시저는 다시 쓰지 않는다.
        let source = "CREATE PROCEDURE p() BEGIN CREATE TEMPORARY TABLE x (a INT); IF 1 THEN SELECT 1; END IF; END";
        assert_eq!(format(source, Dialect::MySql), source);
    }

    #[test]
    fn mysql에서_뒤늦게_예약어가_된_낱말은_이름일_때_바꾸지_않는다() {
        let my = Dialect::MySql;
        // 옛 서버에서는 테이블 이름·별칭일 수 있다(테이블 이름은 서버에 따라 대소문자를 가린다).
        assert_eq!(format("select function.a from t function where function.b = 1", my), "SELECT function.a\nFROM t function\nWHERE function.b = 1");
        assert_eq!(format("select * from rows r join window w on w.id = r.id", my), "SELECT *\nFROM rows r\nJOIN window w ON w.id = r.id");
        // 예약어로 쓴 자리에서는 대문자로 바꾼다.
        let pretty = format("with recursive c as (select 1) select sum(a) over (order by b rows between 1 preceding and current row) from c except select 2", my);
        assert!(pretty.contains("WITH RECURSIVE") && pretty.contains("OVER (") && pretty.contains("ROWS BETWEEN 1 PRECEDING AND CURRENT ROW)") && pretty.contains("EXCEPT"), "{pretty}");
    }

    #[test]
    fn 포맷은_함수와_자리로_알_수_있는_낱말도_대문자로_쓴다() {
        let my = Dialect::MySql;
        let ora = Dialect::Oracle;
        // 함수는 부른 자리에서만. 모르는 함수, 점으로 이은 이름, 열 이름으로 쓴 낱말은 그대로다.
        assert_eq!(
            format("select now(), count(*), ifnull(a, 0), my_func(x), shop.fn(y), count, day, year from t", my),
            "SELECT\n    NOW(),\n    COUNT(*),\n    IFNULL(a, 0),\n    my_func(x),\n    shop.fn(y),\n    count,\n    day,\n    year\nFROM t"
        );
        assert_eq!(
            format("select nvl(a, 0), to_char(sysdate, 'YYYY'), count (*), pkg.fn(a), my_fn(b) from t where regexp_like(a, 'x')", ora),
            "SELECT\n    NVL(a, 0),\n    TO_CHAR(SYSDATE, 'YYYY'),\n    COUNT (*),\n    pkg.fn(a),\n    my_fn(b)\nFROM t\nWHERE REGEXP_LIKE(a, 'x')"
        );
        // 시간 단위, CAST의 자료형, 잠금 절, 자리 표시.
        assert_eq!(
            format("select d + interval 1 day, extract(year from d), timestampdiff(minute, a, b), date_add(d, interval -1 month) from t", my),
            "SELECT\n    d + INTERVAL 1 DAY,\n    EXTRACT(YEAR FROM d),\n    TIMESTAMPDIFF(MINUTE, a, b),\n    DATE_ADD(d, INTERVAL -1 MONTH)\nFROM t"
        );
        assert_eq!(format("select cast(a as signed), cast(b as date), a as date from t", my), "SELECT\n    CAST(a AS SIGNED),\n    CAST(b AS DATE),\n    a AS date\nFROM t");
        assert_eq!(format("select interval '1' day, cast(a as varchar(10)) from dual", ora), "SELECT\n    INTERVAL '1' DAY,\n    CAST(a AS VARCHAR(10))\nFROM dual");
        assert_eq!(
            format("select a from t where name like '%!_%' escape '!' and x = any (select y from u) order by year(d) limit ? offset ? for update skip locked", my),
            "SELECT a\nFROM t\nWHERE name LIKE '%!_%' ESCAPE '!'\n    AND x = ANY (\n        SELECT y\n        FROM u\n    )\nORDER BY YEAR(d)\nLIMIT ? OFFSET ?\nFOR UPDATE SKIP LOCKED"
        );
        assert_eq!(
            format("select match(a) against('x' in boolean mode), group_concat(b order by b separator ',') from t group by c with rollup lock in share mode", my),
            "SELECT\n    MATCH(a) AGAINST('x' IN BOOLEAN MODE),\n    GROUP_CONCAT(b ORDER BY b SEPARATOR ',')\nFROM t\nGROUP BY c WITH ROLLUP\nLOCK IN SHARE MODE"
        );
        // 테이블 만들기: 자료형과 옵션은 대문자로, 열·색인의 이름(date, time)은 그대로.
        assert_eq!(
            format("create table if not exists log (id bigint unsigned not null auto_increment, date date, time time(3), memo text comment '메모', flag boolean default false, created datetime(6) default current_timestamp(6), doc json, primary key (id), key ix (date), constraint fk foreign key (kind) references kind(id) on delete cascade on update no action) engine=InnoDB default charset=utf8mb4 comment='기록'", my),
            "CREATE TABLE IF NOT EXISTS log (\n    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,\n    date DATE,\n    time TIME(3),\n    memo TEXT COMMENT '메모',\n    flag BOOLEAN DEFAULT FALSE,\n    created DATETIME(6) DEFAULT CURRENT_TIMESTAMP(6),\n    doc JSON,\n    PRIMARY KEY (id),\n    KEY ix (date),\n    CONSTRAINT fk FOREIGN KEY (kind) REFERENCES kind(id) ON DELETE CASCADE ON UPDATE NO ACTION\n) ENGINE = InnoDB DEFAULT CHARSET = utf8mb4 COMMENT = '기록'"
        );
        assert_eq!(
            format("create table log (id int generated always as identity, name varchar(10), at timestamp with local time zone) tablespace users nologging", ora),
            "CREATE TABLE log (\n    id INT GENERATED ALWAYS AS IDENTITY,\n    name VARCHAR(10),\n    at TIMESTAMP WITH LOCAL TIME ZONE\n) TABLESPACE users NOLOGGING"
        );
        assert_eq!(format("create or replace view v as select date, year(date) y from log", my), "CREATE OR REPLACE VIEW v AS\nSELECT\n    date,\n    YEAR(date) y\nFROM log");
    }

    #[test]
    fn 붙일_문장_앞에_넣을_글을_나눠_보고_고른다() {
        let (my, ora) = (Dialect::MySql, Dialect::Oracle);
        let sql = "SELECT *\nFROM shop.t;";
        for (before, dialect, glue) in [
            ("", my, Some("")),
            ("  \n", my, Some("")),
            ("select 1;", my, Some("\n\n")),
            ("select 1;\n\n\n", my, Some("\n\n")),
            ("select 1", my, Some(";\n\n")),
            ("select 1 -- 메모", my, Some("\n;\n\n")),
            // 끝의 ;가 주석 안에 있다: 끝난 문장이 아니다.
            ("select 1 from dual -- 메모;", ora, Some("\n;\n\n")),
            ("select 1 # 메모;", my, Some("\n;\n\n")),
            ("select ';'", my, Some(";\n\n")),
            // 끝 표시를 바꿔 둔 글 뒤에는 되돌리는 줄을 넣는다.
            ("delimiter $$\ncreate procedure p() begin select 1; end$$", my, Some("\nDELIMITER ;\n\n")),
            // Oracle의 블록·패키지·타입은 /가 있어야 끝난다.
            ("begin null; end;\n/", ora, Some("\n\n")),
            ("begin null; end;", ora, Some("\n\n")),
            ("create or replace package p as\n  procedure x;\nend p;", ora, Some("\n/\n\n")),
            ("create or replace package body p as\n  procedure x is begin null; end;\nend p;", ora, Some("\n/\n\n")),
            ("create type t as object (a number);", ora, Some("\n/\n\n")),
            ("create or replace package p as\n  procedure x;\nend p;\n/", ora, Some("\n\n")),
            // 닫지 않은 주석·문자열 뒤에는 무엇을 넣어도 묻힌다.
            ("select 1 /* 메모", my, None),
            ("select 'abc", ora, None),
        ] {
            assert_eq!(joiner(before, sql, dialect), glue, "{before:?}");
            if let Some(glue) = glue {
                let whole = format!("{}{glue}{sql}", before.trim_end());
                assert_eq!(split(&whole, dialect).last().map(|last| last.text.as_str()), split(sql, dialect).last().map(|last| last.text.as_str()), "{whole:?}");
            }
        }
    }

    #[test]
    fn 포맷은_이름일_수_있는_자리를_건드리지_않는다() {
        let (my, ora) = (Dialect::MySql, Dialect::Oracle);
        // 이름을 바꾸는 문장의 새 이름(시간 단위와 같은 이름), 계정·역할 이름, 자바 소스는 그대로다.
        for (source, dialect, wanted) in [
            ("rename table day to year", my, "RENAME TABLE day TO year"),
            ("alter table t rename column hour to minute", my, "ALTER TABLE t RENAME COLUMN hour TO minute"),
            ("alter table t drop user", my, "ALTER TABLE t DROP user"),
            ("create user date@localhost identified by 'x'", my, "CREATE USER date@localhost IDENTIFIED BY 'x'"),
            ("alter user json@'%' account lock", my, "ALTER USER json@'%' account LOCK"),
            ("create user a, text identified by 'x'", my, "CREATE USER a, text IDENTIFIED BY 'x'"),
            ("create role comment", my, "CREATE ROLE comment"),
            ("drop user if exists bob", my, "DROP USER IF EXISTS bob"),
            ("select interval '1-2' year to month from dual", ora, "SELECT INTERVAL '1-2' YEAR TO MONTH\nFROM dual"),
            (
                "create or replace java source named hello as public class Hello { public static int count(int a) { if (a > 0) return a; else return 0; } }",
                ora,
                "create or replace java source named hello as public class Hello { public static int count(int a) { if (a > 0) return a; else return 0; } }",
            ),
        ] {
            assert_eq!(format(source, dialect), wanted, "{source}");
        }
        // 트리거의 머리는 모두 대문자가 된다.
        assert!(format("create trigger trg before insert on log for each row begin null; end;", ora).starts_with("CREATE TRIGGER trg BEFORE INSERT ON log FOR EACH ROW BEGIN"));
    }

    #[test]
    fn 포맷은_이름을_대문자로_바꾸지_않는다() {
        let my = Dialect::MySql;
        // MySQL의 테이블 이름은 서버에 따라 대소문자를 가린다: 함수와 이름이 같은 테이블(log)을 LOG로 바꾸면 다른 테이블이다.
        for source in [
            "insert into log(msg, at) values('x', now())",
            "insert log(a) values(1)",
            "replace log(a) values(lower('A'))",
            "with log(a, b) as (select 1, 2) select max(a) from log",
            "select * from (select 1) log(a)",
            "create table log(id int, year year(4))",
            "create table if not exists log(id int)",
            "create view log(a) as select 1",
            "create index ix on log(msg)",
            "create unique index ix on log(msg)",
            "alter table t add constraint fk foreign key (a) references log(id)",
            "call log(1)",
            "select a from log where b = 1",
            "update log set at = now() where log.id = 1",
        ] {
            let out = format(source, my);
            assert!(!out.contains("LOG"), "{source}\n{out}");
        }
        assert_eq!(format("insert into log(msg, at) values('x', now())", my), "INSERT INTO log(msg, at)\nVALUES('x', NOW())");
        assert_eq!(format("with log(a, b) as (select 1, 2) select max(a) from log", my), "WITH log(a, b) AS (\n    SELECT\n        1,\n        2\n)\nSELECT MAX(a)\nFROM log");
        // 열 이름으로 쓴 낱말(결과의 머리가 된다)과 별칭.
        assert_eq!(format("select date, time, year, text, comment, offset, view, user from t", my), "SELECT\n    date,\n    time,\n    year,\n    text,\n    comment,\n    offset,\n    view,\n    user\nFROM t");
        // 고른 부분만 포맷할 때 문장이 아닌 글(이름으로 시작한다)은 건드리지 않는다.
        assert_eq!(format("customers c join orders o on o.id = c.id", my), "customers c join orders o on o.id = c.id");
        assert_eq!(format("truncate", my), "TRUNCATE");
    }

    #[test]
    fn 줄을_다시_쓰지_않는_문장은_대소문자만_바꾼다() {
        let my = Dialect::MySql;
        let ora = Dialect::Oracle;
        for (source, dialect, expected) in [
            ("alter table log add column note text after memo, modify date datetime not null first, change old_name date date, drop date, engine=InnoDB, comment 'x'", my, "ALTER TABLE log ADD COLUMN note TEXT AFTER memo, MODIFY date DATETIME NOT NULL FIRST, CHANGE old_name date DATE, DROP date, ENGINE=InnoDB, COMMENT 'x'"),
            ("drop temporary  table if exists a, b", my, "DROP TEMPORARY  TABLE IF EXISTS a, b"),
            ("drop view if exists v", my, "DROP VIEW IF EXISTS v"),
            ("truncate table log", my, "TRUNCATE TABLE log"),
            ("show tables", my, "SHOW TABLES"),
            ("show full processlist", my, "SHOW FULL PROCESSLIST"),
            ("show create table status", my, "SHOW CREATE TABLE status"),
            ("show table status like 'x%'", my, "SHOW TABLE STATUS LIKE 'x%'"),
            ("show columns from date", my, "SHOW COLUMNS FROM date"),
            ("use Shop", my, "USE Shop"),
            ("explain select a from t\n  where b = now()", my, "EXPLAIN SELECT a FROM t\n  WHERE b = NOW()"),
            ("set names utf8mb4", my, "SET NAMES utf8mb4"),
            ("set global max_connections = 10, session sort_buffer_size = 1", my, "SET GLOBAL max_connections = 10, SESSION sort_buffer_size = 1"),
            ("set @a = now()", my, "SET @a = NOW()"),
            ("set session transaction isolation level read committed", my, "SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED"),
            ("start transaction with consistent snapshot", my, "START TRANSACTION WITH CONSISTENT SNAPSHOT"),
            ("begin", my, "BEGIN"),
            ("commit", my, "COMMIT"),
            ("rollback to savepoint sp1", my, "ROLLBACK TO SAVEPOINT sp1"),
            ("savepoint work", my, "SAVEPOINT work"),
            ("call log(now())", my, "CALL log(NOW())"),
            ("create user 'a'@'%' identified by 'x'", my, "CREATE USER 'a'@'%' IDENTIFIED BY 'x'"),
            // 예약어가 아닌 낱말이 많은 문장과 프로시저 본문은 그대로 둔다(일부만 대문자가 되면 더 읽기 어렵다).
            ("start slave", my, "start slave"),
            ("flush tables with read lock", my, "flush tables with read lock"),
            ("grant select on shop.* to 'a'@'%'", my, "grant select on shop.* to 'a'@'%'"),
            ("create procedure p() begin select now(); end", my, "create procedure p() begin select now(); end"),
            ("declare v number;\nbegin\n  select count(*) into v from t; -- 주석 select\n  dbms_output.put_line(to_char(v));\nexception when others then null;\nend;", ora, "DECLARE v NUMBER;\nBEGIN\n  SELECT COUNT(*) INTO v FROM t; -- 주석 select\n  dbms_output.put_line(TO_CHAR(v));\nEXCEPTION WHEN OTHERS THEN NULL;\nEND;"),
            ("create sequence seq start with 1 increment by 1 nocache nocycle", ora, "CREATE SEQUENCE seq START WITH 1 INCREMENT BY 1 NOCACHE NOCYCLE"),
            ("create user u identified by p default tablespace users quota unlimited on users", ora, "CREATE USER u IDENTIFIED BY p DEFAULT TABLESPACE users QUOTA UNLIMITED ON users"),
            ("grant select, insert on t to public", ora, "GRANT SELECT, INSERT ON t TO PUBLIC"),
            ("drop table t cascade constraints purge", ora, "DROP TABLE t CASCADE CONSTRAINTS PURGE"),
            ("alter table t modify (name varchar2(20)) add time date", ora, "ALTER TABLE t MODIFY (name VARCHAR2(20)) ADD time DATE"),
            ("commit work", ora, "COMMIT WORK"),
            ("set transaction read only", ora, "SET TRANSACTION READ ONLY"),
            ("rollback to sp1", ora, "ROLLBACK TO sp1"),
            // 본문에서는 옵션 낱말(cache)을 변수 이름으로 쓸 수 있다.
            ("create or replace procedure p as cache number; begin null; end;", ora, "CREATE OR REPLACE PROCEDURE p AS cache NUMBER; BEGIN NULL; END;"),
            ("exec log(sysdate)", ora, "EXEC log(SYSDATE)"),
        ] {
            let out = format(source, dialect);
            assert_eq!(out, expected, "{source}");
            assert_eq!(format(&out, dialect), out, "다시 쓰면 달라진다: {source}");
        }
    }

    #[test]
    fn 낱말_없이_시작하는_문장이_많아도_오래_걸리지_않는다() {
        let source = "1;\n".repeat(60_000);
        let began = std::time::Instant::now();
        assert_eq!(split(&source, Dialect::Oracle).len(), 60_000);
        assert!(began.elapsed().as_secs() < 3);
    }

    // ── SQLite ──

    fn lite(source: &str) -> Vec<String> {
        split(source, Dialect::Sqlite).into_iter().map(|s| s.text).collect()
    }

    fn lite_one(source: &str) -> Statement {
        let mut all = split(source, Dialect::Sqlite);
        assert_eq!(all.len(), 1, "{source}");
        all.remove(0)
    }

    #[test]
    fn sqlite의_따옴표와_주석을_가린다() {
        assert_eq!(lite("SELECT 'a\\'; SELECT 2"), vec!["SELECT 'a\\'", "SELECT 2"]);
        assert_eq!(lite("SELECT [a;b], `c;d`, \"e;f\" FROM t; SELECT 1 --x; y\n;"), vec!["SELECT [a;b], `c;d`, \"e;f\" FROM t", "SELECT 1"]);
        assert_eq!(lite("SELECT x'00'; /* a; */ SELECT 1"), vec!["SELECT x'00'", "SELECT 1"]);
        // DELIMITER는 MySQL 클라이언트의 명령이다.
        assert_eq!(lite("DELIMITER //\nSELECT 1//").len(), 1);
    }

    #[test]
    fn sqlite의_트리거는_한_문장이다() {
        let trigger = "CREATE TEMP TRIGGER IF NOT EXISTS g AFTER UPDATE ON t WHEN new.a > 1 BEGIN\n  UPDATE t SET b = CASE WHEN new.a > 2 THEN 1 ELSE 2 END;\n  DELETE FROM u; -- 끝;\nEND";
        assert_eq!(lite(&format!("SELECT 1; {trigger};\nSELECT 2;")), vec!["SELECT 1", trigger, "SELECT 2"]);
        assert_eq!(lite(trigger), vec![trigger]);
        assert_eq!(lite(&format!("EXPLAIN {trigger} ; SELECT 2")).len(), 2);
        // 이름이 trigger인 테이블은 보통 문장이다.
        assert_eq!(lite("CREATE TABLE trigger_log (a); SELECT 1").len(), 2);
        assert_eq!(lite("BEGIN; INSERT INTO t VALUES (1); END;"), vec!["BEGIN", "INSERT INTO t VALUES (1)", "END"]);
    }

    #[test]
    fn sqlite_문장의_종류를_가린다() {
        let kind = |text: &str| lite_one(text).kind;
        for text in ["SELECT 1", "VALUES (1)", "WITH a AS (SELECT 1) SELECT * FROM a", "EXPLAIN DELETE FROM t", "EXPLAIN QUERY PLAN SELECT 1", "PRAGMA table_info(t)", "PRAGMA main.table_info('t')", "PRAGMA user_version", "PRAGMA main.journal_mode"] {
            assert_eq!(kind(text), Kind::Query, "{text}");
        }
        for text in ["PRAGMA user_version = 3", "PRAGMA journal_mode(WAL)", "PRAGMA main.foreign_keys = ON", "PRAGMA optimize", "PRAGMA wal_checkpoint(TRUNCATE)", "ATTACH 'a.db' AS b", "DETACH b"] {
            assert_eq!(kind(text), Kind::Session, "{text}");
        }
        for text in ["INSERT INTO t VALUES (1)", "REPLACE INTO t VALUES (1)", "WITH a AS (SELECT 1) DELETE FROM t WHERE x IN a", "UPDATE t SET a = 1 RETURNING *"] {
            assert_eq!(kind(text), Kind::Dml, "{text}");
        }
        for text in ["CREATE TABLE t (a)", "DROP TABLE t", "ALTER TABLE t ADD b", "REINDEX", "ANALYZE t"] {
            assert_eq!(kind(text), Kind::Ddl, "{text}");
        }
        assert_eq!((kind("COMMIT"), kind("END TRANSACTION"), kind("ROLLBACK"), kind("ROLLBACK TO s")), (Kind::Commit, Kind::Commit, Kind::Rollback, Kind::Other));
        assert_eq!((kind("BEGIN IMMEDIATE"), kind("VACUUM"), kind("SAVEPOINT s")), (Kind::Other, Kind::Other, Kind::Other));
    }

    #[test]
    fn sqlite는_트랜잭션에서_돌릴_문장을_가린다() {
        let begins = |text: &str| lite_one(text).needs_begin();
        for text in ["INSERT INTO t VALUES (1)", "CREATE TABLE t (a)", "DROP TABLE t", "SAVEPOINT s", "PRAGMA user_version = 5", "PRAGMA main.application_id(7)"] {
            assert!(begins(text), "{text}");
        }
        for text in ["SELECT 1", "PRAGMA foreign_keys = ON", "PRAGMA user_version", "PRAGMA journal_mode = WAL", "VACUUM", "ATTACH 'a' AS b", "DETACH b", "BEGIN", "COMMIT", "RELEASE s", "ROLLBACK TO s"] {
            assert!(!begins(text), "{text}");
        }
        // DDL은 하던 일을 커밋하지 않는다.
        assert!(!lite_one("CREATE TABLE t (a)").ends_transaction(Dialect::Sqlite));
        assert!(lite_one("CREATE TABLE t (a)").opens_transaction(Dialect::Sqlite));
        assert!(lite_one("END").ends_transaction(Dialect::Sqlite));
    }

    #[test]
    fn sqlite의_읽기_전용과_위험한_문장() {
        let ok = |text: &str| lite_one(text).read_only_ok(Dialect::Sqlite);
        for text in ["SELECT 1", "PRAGMA table_info(t)", "ATTACH 'a' AS b", "BEGIN", "COMMIT", "EXPLAIN DELETE FROM t"] {
            assert!(ok(text), "{text}");
        }
        for text in ["INSERT INTO t VALUES (1)", "CREATE TEMP TABLE t (a)", "VACUUM", "REINDEX", "모르는 문장"] {
            assert!(!ok(text), "{text}");
        }
        let risk = |text: &str| lite_one(text).risk(Dialect::Sqlite);
        assert_eq!(risk("DELETE FROM t"), Some(Risk::NoWhere));
        assert_eq!(risk("DELETE FROM t WHERE a = 1"), None);
        assert_eq!(risk("DROP VIEW v"), Some(Risk::Drop));
        assert_eq!(risk("ALTER TABLE t DROP COLUMN a"), Some(Risk::Drop));
    }

    #[test]
    fn sqlite의_빈_바인드_변수를_찾는다() {
        let unbound = |text: &str| lite_one(text).unbound(Dialect::Sqlite);
        assert_eq!(unbound("SELECT * FROM t WHERE a = :id").as_deref(), Some(":id"));
        assert_eq!(unbound("SELECT ?1").as_deref(), Some("?1"));
        assert_eq!(unbound("SELECT ? + 1").as_deref(), Some("?"));
        assert_eq!(unbound("SELECT @a").as_deref(), Some("@a"));
        assert_eq!(unbound("SELECT $a").as_deref(), Some("$a"));
        assert_eq!(unbound("SELECT ':id ?', a$b, json->>'$.a' FROM t -- :x"), None);
        assert_eq!(Statement { start: 0, end: 0, text: "SELECT :a".into(), kind: Kind::Query }.unbound(Dialect::Oracle), None);
    }

    #[test]
    fn sqlite를_포맷한다() {
        let f = |text: &str| format(text, Dialect::Sqlite);
        assert_eq!(f("select desc, key, end from t order by desc desc, key asc limit 10 offset 5;"), "SELECT\n    desc,\n    key,\n    end\nFROM t\nORDER BY desc DESC, key ASC\nLIMIT 10 OFFSET 5;");
        assert_eq!(f("select a==b, count(*), date from t left join u using(id)"), "SELECT\n    a == b,\n    COUNT(*),\n    date\nFROM t\nLEFT JOIN u USING (id)");
        assert_eq!(f("insert or replace into t(a, b) values (1, 2) on conflict(a) do update set b = 2 returning *"), "INSERT OR REPLACE INTO t(a, b)\nVALUES (1, 2)\nON CONFLICT(a) DO UPDATE SET b = 2\nRETURNING *");
        assert_eq!(f("pragma table_info(t)"), "PRAGMA table_info(t)");
        // 트리거는 그대로 둔다.
        let trigger = "create trigger g after insert on t begin select 1; end;";
        assert_eq!(f(trigger), trigger);
        // 이름은 바꾸지 않는다.
        assert!(f("create table t (key text, first integer primary key, `where` int) without rowid").contains("first INTEGER PRIMARY KEY"));
    }

    #[test]
    fn sqlite의_이름을_따옴표로_감싼다() {
        assert_eq!(quote_name("a\"b", Dialect::Sqlite), "\"a\"\"b\"");
        assert!(keywords(Dialect::Sqlite).contains(&"PRAGMA") && !keywords(Dialect::Sqlite).contains(&"PROCEDURE"));
        assert_eq!(joiner("SELECT 1", "SELECT 2;", Dialect::Sqlite), Some(";\n\n"));
    }
}
