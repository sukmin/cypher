package cypher.db;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileDescriptor;
import java.io.FileOutputStream;
import java.io.InputStreamReader;
import java.io.PrintStream;
import java.lang.reflect.Method;
import java.net.URL;
import java.net.URLClassLoader;
import java.nio.charset.StandardCharsets;
import java.sql.SQLException;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.TimeUnit;

/**
 * Cypher의 DB 중계 프로그램. Cypher(cypher.exe)가 띄우고, 표준 입력으로 요청을 받아 JDBC로 DB에 전하고
 * 표준 출력으로 답한다. 요청과 답은 한 줄에 JSON 객체 하나다(UTF-8).
 *
 *   요청 {"id": 1, "op": "exec", "session": "s1", "sql": "SELECT 1 FROM DUAL"}
 *   답   {"id": 1, "ok": true, ...}  또는  {"id": 1, "ok": false, "error": {"message": "...", "code": 942, ...}}
 *
 * 여기서는 판단하지 않는다: 어떤 문장을 돌려도 되는지, 비밀번호를 어디에 두는지는 Cypher가 정한다.
 * 표준 입력이 닫히면(Cypher가 끝나면) 모든 접속을 되돌리고 닫은 뒤 끝난다.
 */
public final class Main {
    /** 앱과 주고받는 말의 판 번호. 앱이 아는 번호와 다르면(앱만 또는 이 프로그램만 새것이면) 앱이 접속을 거절한다. */
    private static final String VERSION = "3";
    private static final Map<String, Session> SESSIONS = new ConcurrentHashMap<>();
    /** 접속하는 중인 번호와, 그 가운데 앱이 기다리기를 그만둔 번호. 둘 다 OPENING을 잠그고 만진다. */
    private static final java.util.Set<String> OPENING = new java.util.HashSet<>();
    private static final java.util.Set<String> ABANDONED = new java.util.HashSet<>();
    /** 취소·강제 끊기처럼 요청을 읽는 스레드를 붙잡으면 안 되는 일을 돌린다. */
    private static final ExecutorService SIDE = Executors.newCachedThreadPool((task) -> {
        Thread thread = new Thread(task, "db-side");
        thread.setDaemon(true);
        return thread;
    });
    /** 드라이버 파일 묶음마다 클래스 로더 하나: 같은 이름의 클래스를 가진 여러 버전을 함께 쓴다. */
    private static final Map<String, URLClassLoader> LOADERS = new HashMap<>();
    private static PrintStream out;

    private Main() {}

    public static void main(String[] args) throws Exception {
        // 이 프로그램의 시간대는 UTC로 둔다(드라이버를 읽기 전에). PC의 시간대에는 없는 시각이 있어(서머타임으로 건너뛴 시간)
        // 드라이버가 날짜를 만들다 값을 옮길 수 있다. DB 세션의 시간대는 접속마다 따로 맞춘다.
        java.util.TimeZone.setDefault(java.util.TimeZone.getTimeZone("UTC"));
        out = new PrintStream(new FileOutputStream(FileDescriptor.out), false, StandardCharsets.UTF_8);
        // 드라이버가 표준 출력에 쓰는 글이 답에 섞이지 않게 한다.
        System.setOut(System.err);
        BufferedReader in = new BufferedReader(new InputStreamReader(System.in, StandardCharsets.UTF_8), 1 << 16);
        String line;
        while ((line = in.readLine()) != null) {
            if (!line.isBlank()) handle(line);
        }
        shutdown();
    }

    @SuppressWarnings("unchecked")
    private static void handle(String line) {
        Object id = null;
        try {
            Object parsed = Json.parse(line);
            if (!(parsed instanceof Map<?, ?>)) throw new IllegalArgumentException("요청은 객체여야 합니다");
            Map<String, Object> request = (Map<String, Object>) parsed;
            id = request.get("id");
            dispatch(id, Json.need(request, "op"), request);
        } catch (Throwable err) {
            fail(id, err, null);
        }
    }

    private static void dispatch(Object id, String op, Map<String, Object> request) throws Exception {
        if (op.equals("hello")) {
            Map<String, Object> answer = new LinkedHashMap<>();
            answer.put("version", VERSION);
            answer.put("java", System.getProperty("java.version"));
            reply(id, answer);
            return;
        }
        String key = Json.need(request, "session");
        if (op.equals("open")) {
            open(id, key, request);
            return;
        }
        if (op.equals("forget")) {
            // 앱이 접속을 기다리다 그만두었다: 아직 접속하는 중이면 되는 대로 닫고, 이미 됐으면 지금 닫는다.
            Session made;
            synchronized (OPENING) {
                if (OPENING.contains(key)) ABANDONED.add(key);
                made = SESSIONS.remove(key);
            }
            if (made != null) {
                SIDE.execute(made::cancel);
                made.worker.execute(made::close);
                made.worker.shutdown();
            }
            reply(id, new LinkedHashMap<>());
            return;
        }
        Session session = SESSIONS.get(key);
        if (session == null) throw new IllegalStateException("접속이 끊겼습니다. 다시 접속해 주세요.");
        switch (op) {
            // 취소와 강제 끊기는 요청을 읽는 스레드에서 하지 않는다: 드라이버가 따로 접속해 문장을 죽이느라
            // (서버가 답하지 않으면 오래) 기다리는 동안 다른 접속의 요청까지 읽히지 않는다.
            case "cancel": {
                // 무엇을 취소할지는 받은 차례대로 여기서 정한다: 뒤에 받은 일은 취소하지 않는다.
                long upto = session.stop();
                SIDE.execute(() -> {
                    session.cancel(upto);
                    reply(id, new LinkedHashMap<>());
                    session.cancelAgain(upto);
                });
                return;
            }
            case "abort":
                SESSIONS.remove(key);
                SIDE.execute(() -> {
                    session.abort();
                    reply(id, new LinkedHashMap<>());
                });
                return;
            case "close":
                SIDE.execute(session::cancel);
                // 다 닫은 뒤에 목록에서 지운다: 닫기가 서버를 기다리며 멈추면 앱이 강제 끊기(abort)를 보낼 수 있어야 한다.
                run(id, session, () -> {
                    try {
                        session.close();
                    } finally {
                        SESSIONS.remove(key, session);
                    }
                    return new LinkedHashMap<>();
                });
                session.worker.shutdown();
                return;
            case "state":
                run(id, session, () -> {
                    Map<String, Object> answer = new LinkedHashMap<>();
                    answer.put("txn", session.inTransaction());
                    return answer;
                });
                return;
            case "rezone":
                run(id, session, () -> {
                    Map<String, Object> answer = new LinkedHashMap<>();
                    answer.put("zone", session.rezone());
                    return answer;
                });
                return;
            case "output":
                run(id, session, () -> {
                    Map<String, Object> answer = new LinkedHashMap<>();
                    answer.put("output", session.pendingOutput());
                    return answer;
                });
                return;
            case "exec": {
                long turn = session.issue();
                run(id, session, () -> session.exec(request, turn));
                return;
            }
            case "fetch": {
                long turn = session.issue();
                run(id, session, () -> session.fetch(request, turn));
                return;
            }
            case "closeCursor":
                run(id, session, () -> {
                    session.closeCursor(Json.number(request, "cursor", 0));
                    return new LinkedHashMap<>();
                });
                return;
            case "commit":
                run(id, session, () -> {
                    session.commit();
                    return new LinkedHashMap<>();
                });
                return;
            case "rollback":
                run(id, session, () -> {
                    session.rollback();
                    return new LinkedHashMap<>();
                });
                return;
            case "export": {
                long turn = session.issue();
                run(id, session, () -> session.export(request, turn));
                return;
            }
            default:
                throw new IllegalArgumentException("모르는 요청입니다: " + op);
        }
    }

    private interface Work {
        Map<String, Object> run() throws Exception;
    }

    /** 그 접속의 일꾼 스레드에서 돌리고 답한다. */
    private static void run(Object id, Session session, Work work) {
        try {
            session.worker.execute(() -> {
                try {
                    reply(id, work.run());
                } catch (Throwable err) {
                    fail(id, err, session);
                }
            });
        } catch (RejectedExecutionException err) {
            fail(id, new IllegalStateException("접속이 끊겼습니다. 다시 접속해 주세요."), null);
        }
    }

    private static void open(Object id, String key, Map<String, Object> request) throws Exception {
        if (SESSIONS.containsKey(key)) throw new IllegalStateException("이미 쓰고 있는 접속 번호입니다: " + key);
        ClassLoader loader = loader(request.get("jars"));
        synchronized (OPENING) {
            OPENING.add(key);
        }
        ExecutorService worker = Executors.newSingleThreadExecutor((task) -> {
            Thread thread = new Thread(task, "db-" + key);
            thread.setDaemon(true);
            // 드라이버는 자원과 부속 클래스를 이 로더에서 찾는다.
            thread.setContextClassLoader(loader);
            return thread;
        });
        worker.execute(() -> {
            try {
                Map<String, Object> answer = new LinkedHashMap<>();
                Session session = Session.open(key, worker, loader, request, answer);
                boolean abandoned;
                synchronized (OPENING) {
                    OPENING.remove(key);
                    abandoned = ABANDONED.remove(key);
                    if (!abandoned) SESSIONS.put(key, session);
                }
                if (abandoned) {
                    // 앱은 이미 기다리기를 그만두었다: 주인 없는 접속을 남기지 않는다.
                    session.close();
                    worker.shutdown();
                    fail(id, new IllegalStateException("접속을 그만두었습니다."), null);
                    return;
                }
                reply(id, answer);
            } catch (Throwable err) {
                synchronized (OPENING) {
                    OPENING.remove(key);
                    ABANDONED.remove(key);
                }
                worker.shutdown();
                fail(id, err, null);
            }
        });
    }

    private static synchronized ClassLoader loader(Object jars) throws Exception {
        if (!(jars instanceof List<?> list) || list.isEmpty()) throw new IllegalArgumentException("요청에 드라이버 파일이 없습니다");
        String key = list.toString();
        URLClassLoader known = LOADERS.get(key);
        if (known != null) return known;
        List<URL> urls = new ArrayList<>();
        for (Object jar : list) {
            File file = new File(jar.toString());
            if (!file.isFile()) throw new IllegalStateException("드라이버 파일이 없습니다: " + file);
            urls.add(file.toURI().toURL());
        }
        URLClassLoader made = new URLClassLoader(urls.toArray(new URL[0]), ClassLoader.getPlatformClassLoader());
        LOADERS.put(key, made);
        return made;
    }

    // ───────────────────────── 답 ─────────────────────────

    private static void reply(Object id, Map<String, Object> answer) {
        Map<String, Object> line = new LinkedHashMap<>();
        line.put("id", id);
        line.put("ok", true);
        line.putAll(answer);
        send(line);
    }

    private static void fail(Object id, Throwable err, Session session) {
        Map<String, Object> error = new LinkedHashMap<>();
        if (err instanceof SQLException sql) {
            error.put("kind", "sql");
            error.put("message", Session.plainSqlite(messages(sql)));
            error.put("code", sql.getErrorCode());
            error.put("state", sql.getSQLState());
            Integer position = position(sql);
            if (position != null) error.put("position", position);
        } else if (err instanceof IllegalStateException || err instanceof IllegalArgumentException) {
            error.put("kind", "host");
            error.put("message", String.valueOf(err.getMessage()));
        } else if (err instanceof OutOfMemoryError) {
            error.put("kind", "host");
            error.put("message", "결과가 너무 커서 읽지 못했습니다(메모리 부족).");
        } else {
            error.put("kind", "host");
            error.put("message", err.toString());
            err.printStackTrace();
        }
        if (session != null && session.lost()) error.put("lost", true);
        Map<String, Object> line = new LinkedHashMap<>();
        line.put("id", id);
        line.put("ok", false);
        line.put("error", error);
        send(line);
    }

    /** 이어진 오류의 글을 모은다(같은 글은 한 번만, 셋까지). */
    private static String messages(SQLException err) {
        List<String> seen = new ArrayList<>();
        for (SQLException at = err; at != null && seen.size() < 3; at = at.getNextException()) {
            String message = at.getMessage();
            if (message == null || message.isBlank()) message = at.toString();
            message = message.strip();
            if (!seen.contains(message)) seen.add(message);
        }
        if (seen.size() == 1) {
            Throwable cause = err.getCause();
            if (cause != null && !(cause instanceof SQLException) && cause.getMessage() != null) {
                String more = cause.getMessage().strip();
                if (!more.isEmpty() && !seen.get(0).contains(more)) seen.add(more);
            }
        }
        return String.join("\n", seen);
    }

    /** Oracle 드라이버가 알려 주는 오류 자리(문장 안의 글자 번호). 없으면 null. */
    private static Integer position(SQLException err) {
        Throwable cause = err.getCause();
        if (cause == null || !cause.getClass().getName().endsWith("OracleDatabaseException")) return null;
        try {
            Method method = cause.getClass().getMethod("getErrorPosition");
            Object value = method.invoke(cause);
            return value instanceof Integer n && n >= 0 ? n : null;
        } catch (ReflectiveOperationException | RuntimeException failed) {
            return null;
        }
    }

    private static void send(Map<String, Object> line) {
        String text;
        try {
            text = Json.write(line);
        } catch (Throwable err) {
            text = "{\"id\":" + Json.write(line.get("id")) + ",\"ok\":false,\"error\":{\"kind\":\"host\",\"message\":\"답을 만들지 못했습니다\"}}";
        }
        synchronized (Main.class) {
            out.print(text);
            out.print('\n');
            out.flush();
        }
    }

    // ───────────────────────── 끝내기 ─────────────────────────

    /** Cypher가 끝났다: 접속마다 하던 문장을 멈추고 되돌리고 닫는다. 답이 없는 서버를 기다리지는 않는다. */
    private static void shutdown() {
        List<Future<?>> closing = new ArrayList<>();
        for (Session session : SESSIONS.values()) {
            // 취소는 옆 스레드에서 한다: 드라이버가 취소하려고 서버에 새로 접속하는 동안(답 없는 서버면 접속 시간 한도까지)
            // 여기서 기다리면 아래의 3초 한도가 그 뒤에야 시작된다.
            SIDE.execute(session::cancel);
            try {
                closing.add(session.worker.submit(session::close));
            } catch (RejectedExecutionException ignored) {
                // 이미 버린 접속이다.
            }
        }
        long until = System.nanoTime() + TimeUnit.SECONDS.toNanos(3);
        for (Future<?> future : closing) {
            try {
                future.get(Math.max(1, until - System.nanoTime()), TimeUnit.NANOSECONDS);
            } catch (Exception ignored) {
                // 기다릴 만큼 기다렸다. 프로세스가 끝나면 서버가 되돌린다.
            }
        }
        Runtime.getRuntime().halt(0);
    }
}
