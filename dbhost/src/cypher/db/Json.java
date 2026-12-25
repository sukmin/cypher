package cypher.db;

import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * 아주 작은 JSON 읽기·쓰기. 바깥 라이브러리 없이 요청(한 줄에 객체 하나)을 읽고 답을 쓴다.
 *
 * 읽은 값은 Map(객체), List(배열), String, Long·Double(숫자), Boolean, null 이다.
 */
final class Json {
    private final String text;
    private int at;

    private Json(String text) {
        this.text = text;
    }

    /** 한 줄을 읽는다. 문법에 맞지 않으면 IllegalArgumentException. */
    static Object parse(String text) {
        Json reader = new Json(text);
        reader.blank();
        Object value = reader.value(0);
        reader.blank();
        if (reader.at != text.length()) throw reader.bad("값 뒤에 글이 더 있습니다");
        return value;
    }

    private IllegalArgumentException bad(String why) {
        return new IllegalArgumentException("JSON " + at + "번째 글자: " + why);
    }

    private void blank() {
        while (at < text.length()) {
            char c = text.charAt(at);
            if (c == ' ' || c == '\t' || c == '\n' || c == '\r') at++;
            else break;
        }
    }

    private Object value(int depth) {
        if (depth > 64) throw bad("너무 깊습니다");
        if (at >= text.length()) throw bad("값이 없습니다");
        char c = text.charAt(at);
        switch (c) {
            case '{': return object(depth);
            case '[': return array(depth);
            case '"': return string();
            case 't': return word("true", Boolean.TRUE);
            case 'f': return word("false", Boolean.FALSE);
            case 'n': return word("null", null);
            default: return number();
        }
    }

    private Object word(String word, Object value) {
        if (!text.startsWith(word, at)) throw bad("모르는 값입니다");
        at += word.length();
        return value;
    }

    private Map<String, Object> object(int depth) {
        Map<String, Object> map = new LinkedHashMap<>();
        at++;
        blank();
        if (at < text.length() && text.charAt(at) == '}') {
            at++;
            return map;
        }
        for (;;) {
            blank();
            if (at >= text.length() || text.charAt(at) != '"') throw bad("키가 와야 합니다");
            String key = string();
            blank();
            if (at >= text.length() || text.charAt(at) != ':') throw bad("':'가 와야 합니다");
            at++;
            blank();
            map.put(key, value(depth + 1));
            blank();
            if (at >= text.length()) throw bad("객체가 닫히지 않았습니다");
            char c = text.charAt(at++);
            if (c == '}') return map;
            if (c != ',') throw bad("','나 '}'가 와야 합니다");
        }
    }

    private List<Object> array(int depth) {
        List<Object> list = new ArrayList<>();
        at++;
        blank();
        if (at < text.length() && text.charAt(at) == ']') {
            at++;
            return list;
        }
        for (;;) {
            blank();
            list.add(value(depth + 1));
            blank();
            if (at >= text.length()) throw bad("배열이 닫히지 않았습니다");
            char c = text.charAt(at++);
            if (c == ']') return list;
            if (c != ',') throw bad("','나 ']'가 와야 합니다");
        }
    }

    private String string() {
        StringBuilder out = new StringBuilder();
        at++;
        for (;;) {
            if (at >= text.length()) throw bad("문자열이 닫히지 않았습니다");
            char c = text.charAt(at++);
            if (c == '"') return out.toString();
            if (c != '\\') {
                out.append(c);
                continue;
            }
            if (at >= text.length()) throw bad("문자열이 닫히지 않았습니다");
            char e = text.charAt(at++);
            switch (e) {
                case 'n': out.append('\n'); break;
                case 't': out.append('\t'); break;
                case 'r': out.append('\r'); break;
                case 'b': out.append('\b'); break;
                case 'f': out.append('\f'); break;
                case 'u':
                    if (at + 4 > text.length()) throw bad("\\u 뒤가 짧습니다");
                    try {
                        out.append((char) Integer.parseInt(text.substring(at, at + 4), 16));
                    } catch (NumberFormatException err) {
                        throw bad("\\u 뒤가 16진수가 아닙니다");
                    }
                    at += 4;
                    break;
                default: out.append(e); // \" \\ \/
            }
        }
    }

    private Object number() {
        int from = at;
        while (at < text.length() && "+-0123456789.eE".indexOf(text.charAt(at)) >= 0) at++;
        String part = text.substring(from, at);
        if (part.isEmpty()) throw bad("모르는 값입니다");
        try {
            if (part.indexOf('.') < 0 && part.indexOf('e') < 0 && part.indexOf('E') < 0) return Long.parseLong(part);
            return Double.parseDouble(part);
        } catch (NumberFormatException err) {
            throw bad("숫자가 아닙니다");
        }
    }

    // ───────────────────────── 쓰기 ─────────────────────────

    static String write(Object value) {
        StringBuilder out = new StringBuilder(256);
        write(out, value);
        return out.toString();
    }

    static void write(StringBuilder out, Object value) {
        if (value == null) {
            out.append("null");
        } else if (value instanceof String s) {
            quote(out, s);
        } else if (value instanceof Number || value instanceof Boolean) {
            out.append(value);
        } else if (value instanceof Map<?, ?> map) {
            out.append('{');
            boolean first = true;
            for (Map.Entry<?, ?> entry : map.entrySet()) {
                if (!first) out.append(',');
                first = false;
                quote(out, String.valueOf(entry.getKey()));
                out.append(':');
                write(out, entry.getValue());
            }
            out.append('}');
        } else if (value instanceof Iterable<?> list) {
            out.append('[');
            boolean first = true;
            for (Object item : list) {
                if (!first) out.append(',');
                first = false;
                write(out, item);
            }
            out.append(']');
        } else {
            quote(out, value.toString());
        }
    }

    /** 문자열을 따옴표로 감싼다. 답은 한 줄에 하나이므로 줄 바꿈과 제어 문자는 반드시 풀어 쓴다. */
    private static void quote(StringBuilder out, String s) {
        out.append('"');
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            switch (c) {
                case '"': out.append("\\\""); break;
                case '\\': out.append("\\\\"); break;
                case '\n': out.append("\\n"); break;
                case '\r': out.append("\\r"); break;
                case '\t': out.append("\\t"); break;
                default:
                    // 짝 없는 대리 문자(데이터에 깨진 글자가 들어 있을 수 있다)는 UTF-8로 쓸 수 없고, 16진수로 풀어 쓰면
                    // 앱이 그 답을 통째로 읽지 못한다: 깨진 글자를 뜻하는 U+FFFD로 바꾼다.
                    boolean lone = Character.isSurrogate(c) && !(
                        (Character.isHighSurrogate(c) && i + 1 < s.length() && Character.isLowSurrogate(s.charAt(i + 1)))
                        || (Character.isLowSurrogate(c) && i > 0 && Character.isHighSurrogate(s.charAt(i - 1))));
                    if (lone) {
                        out.append('\ufffd');
                    } else if (c < 0x20 || c == 0x7f || c == 0x2028 || c == 0x2029) {
                        out.append(String.format("\\u%04x", (int) c));
                    } else {
                        out.append(c);
                    }
            }
        }
        out.append('"');
    }

    // ───────────────────────── 요청에서 값 꺼내기 ─────────────────────────

    static String text(Map<String, Object> map, String key) {
        Object value = map.get(key);
        return value == null ? null : value.toString();
    }

    static String need(Map<String, Object> map, String key) {
        String value = text(map, key);
        if (value == null || value.isEmpty()) throw new IllegalArgumentException("요청에 " + key + " 값이 없습니다");
        return value;
    }

    static long number(Map<String, Object> map, String key, long fallback) {
        Object value = map.get(key);
        return value instanceof Number n ? n.longValue() : fallback;
    }

    static boolean flag(Map<String, Object> map, String key) {
        return Boolean.TRUE.equals(map.get(key));
    }
}
