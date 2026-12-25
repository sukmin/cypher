package cypher.db;

import java.io.BufferedWriter;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.OutputStreamWriter;
import java.io.Writer;
import java.math.BigDecimal;
import java.math.BigInteger;
import java.nio.charset.StandardCharsets;
import java.sql.Blob;
import java.sql.CallableStatement;
import java.sql.Clob;
import java.sql.Connection;
import java.sql.DatabaseMetaData;
import java.sql.Driver;
import java.sql.PreparedStatement;
import java.sql.ResultSet;
import java.sql.ResultSetMetaData;
import java.sql.SQLException;
import java.sql.SQLWarning;
import java.sql.Statement;
import java.sql.Timestamp;
import java.sql.Types;
import java.time.DateTimeException;
import java.time.Instant;
import java.time.LocalDateTime;
import java.time.OffsetDateTime;
import java.time.ZoneId;
import java.time.ZoneOffset;
import java.time.ZonedDateTime;
import java.util.ArrayList;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Properties;
import java.util.concurrent.ExecutorService;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * 접속 하나. 요청은 이 접속의 일꾼 스레드에서 차례로 돌고(JDBC 접속은 한 번에 한 가지만 한다),
 * 취소와 강제 끊기만 요청을 읽는 스레드에서 바로 한다.
 *
 * 자동 커밋은 늘 끈다. 닫을 때는 먼저 롤백한다: Oracle 드라이버는 그냥 닫으면 하던 일을 커밋한다.
 *
 * SQLite는 드라이버의 자동 커밋을 켠 채로 두고 트랜잭션을 여기서 연다: 앱이 begin이라고 한 문장(바꾸는 문장) 앞에만 BEGIN을
 * 보낸다. 드라이버에 맡기면 늘 BEGIN 안에 있어, 조회만 해도 파일의 잠금을 쥐고 PRAGMA·VACUUM은 돌지 않는다.
 */
final class Session {
    /** 열어 둔 채 이어 읽을 수 있는 결과의 수. 넘치면 가장 오래된 것을 닫는다. */
    private static final int MAX_CURSORS = 8;
    /** 칸 하나에서 화면으로 보내는 글자 수. */
    private static final int CELL_CHARS = 32768;
    /** 한 번에 보내는 글자 수가 이만큼을 넘으면 그 뒤 칸은 짧게 자른다(큰 글 열이 든 결과). */
    private static final long PAGE_BUDGET = 2_000_000;
    private static final int CELL_CHARS_TIGHT = 256;
    private static final int BINARY_PREVIEW = 256;
    private static final int MAX_RESULTS = 50;
    private static final int MAX_WARNINGS = 20;
    private static final int OUTPUT_CHARS = 1_000_000;

    final String id;
    final ExecutorService worker;
    private final Connection conn;
    private final boolean oracle;
    private final boolean mysql;
    private final boolean sqlite;
    /** 세션 시간대: TIMESTAMP WITH LOCAL TIME ZONE을 이 시간대의 시각으로 보여 준다. */
    private volatile ZoneId zone;
    private final ClassLoader loader;
    private volatile Statement running;
    /**
     * 돌리는 일(exec·fetch·export)에 받은 차례대로 붙이는 번호: 마지막으로 붙인 것, 여기까지는 취소된 것, 지금 도는 것.
     * 취소는 그보다 먼저 받은 일에만 듣는다. 일이 시작되기 전에 온 취소를 놓치지 않고, 늦게 온 취소가 다음 일을 멈추지도 않는다.
     */
    private volatile long issued;
    private volatile long stopped;
    private volatile long current;
    private final LinkedHashMap<Long, Cursor> cursors = new LinkedHashMap<>();
    private long nextCursor = 1;

    private static final class Cursor {
        final Statement statement;
        final ResultSet rows;
        final Col[] cols;
        /** rows가 아직 보내지 않은 줄에 이미 서 있다. */
        boolean pending;

        Cursor(Statement statement, ResultSet rows, Col[] cols, boolean pending) {
            this.statement = statement;
            this.rows = rows;
            this.cols = cols;
            this.pending = pending;
        }
    }

    private record Page(List<Object> rows, boolean more) {}

    private Session(String id, ExecutorService worker, Connection conn, ClassLoader loader, boolean oracle, boolean mysql, boolean sqlite, ZoneId zone) {
        this.id = id;
        this.worker = worker;
        this.conn = conn;
        this.loader = loader;
        this.oracle = oracle;
        this.mysql = mysql;
        this.sqlite = sqlite;
        this.zone = zone;
    }

    // ───────────────────────── 접속 ─────────────────────────

    /** 드라이버로 접속한다. 일꾼 스레드에서 부른다(접속은 오래 걸릴 수 있다). */
    @SuppressWarnings("unchecked")
    static Session open(String id, ExecutorService worker, ClassLoader loader, Map<String, Object> request, Map<String, Object> answer)
            throws Exception {
        String driverClass = Json.need(request, "driverClass");
        String url = Json.need(request, "url");
        Properties props = new Properties();
        Object extra = request.get("props");
        if (extra instanceof Map<?, ?> map) {
            for (Map.Entry<String, Object> entry : ((Map<String, Object>) map).entrySet()) {
                if (entry.getValue() != null) props.setProperty(entry.getKey(), entry.getValue().toString());
            }
        }
        String user = Json.text(request, "user");
        String password = Json.text(request, "password");
        if (user != null) props.setProperty("user", user);
        if (password != null) props.setProperty("password", password);

        boolean oracle = driverClass.startsWith("oracle.");
        boolean mysql = driverClass.contains("mysql");
        boolean sqlite = driverClass.startsWith("org.sqlite.");
        if (sqlite) sqliteLibrary(request.get("jars"));
        // 시간대는 접속하기 전에 읽어 본다: 잘못 적었으면 접속하지 않고 알린다.
        ZoneId zone = null;
        String wanted = Json.text(request, "zone");
        if (wanted != null && !wanted.isBlank()) {
            try {
                zone = ZoneId.of(wanted.trim()).normalized();
            } catch (DateTimeException err) {
                throw new IllegalArgumentException("시간대를 알 수 없습니다: " + wanted.trim() + " (예: Asia/Seoul, UTC, +09:00)");
            }
        }

        Driver driver;
        try {
            driver = (Driver) Class.forName(driverClass, true, loader).getDeclaredConstructor().newInstance();
        } catch (ClassNotFoundException | LinkageError err) {
            throw new IllegalStateException("드라이버를 읽지 못했습니다: " + err);
        }
        Connection conn = driver.connect(url, props);
        // 주소는 적지 않는다(주소에 계정을 적어 둔 경우가 있다).
        if (conn == null) throw new IllegalStateException("드라이버가 이 접속 주소를 받지 않았습니다. 주소의 형식을 확인하세요.");
        try {
            if (sqlite) {
                // SQLite는 파일을 열 때 내용을 보지 않는다: 여기서 한 번 읽어 DB 파일이 아니거나 열 수 없으면 알린다.
                try (Statement statement = conn.createStatement(); ResultSet set = statement.executeQuery("PRAGMA schema_version")) {
                    set.next();
                }
            } else {
                conn.setAutoCommit(false);
            }
            if (zone != null) answer.put("zone", applyZone(conn, loader, zone, oracle, mysql, answer));
            // SQLite의 읽기 전용은 파일을 여는 방식(open_mode)으로 정했다.
            if (Json.flag(request, "readOnly") && !sqlite) {
                try {
                    conn.setReadOnly(true);
                } catch (SQLException | LinkageError ignored) {
                    // 읽기 전용은 앱이 문장 종류로도 막는다.
                }
            }
            DatabaseMetaData meta = conn.getMetaData();
            answer.put("product", safe(meta::getDatabaseProductName));
            answer.put("productVersion", safe(meta::getDatabaseProductVersion));
            answer.put("major", safeInt(meta::getDatabaseMajorVersion));
            answer.put("minor", safeInt(meta::getDatabaseMinorVersion));
            answer.put("driver", safe(meta::getDriverName));
            answer.put("driverVersion", safe(meta::getDriverVersion));
            answer.put("user", safe(meta::getUserName));
            answer.put("catalog", safe(conn::getCatalog));
            answer.put("schema", safe(conn::getSchema)); // JDBC 4.1: 옛 드라이버에는 없다
        } catch (Throwable err) {
            // 무엇으로 실패했든(옛 드라이버에 없는 메서드를 불러 난 오류도) 열린 접속을 남기지 않는다.
            try {
                conn.close();
            } catch (Throwable ignored) {
                // 접속하자마자 실패했다: 닫기 실패는 덮는다.
            }
            throw err;
        }
        return new Session(id, worker, conn, loader, oracle, mysql, sqlite, zone == null ? ZoneOffset.UTC : zone);
    }

    /**
     * SQLite의 네이티브 라이브러리를 드라이버 옆의 native 폴더에서 읽게 한다(빌드할 때 드라이버의 묶음에서 꺼내 둔 것).
     * 그대로 두면 드라이버가 켤 때마다 DLL을 임시 폴더에 풀어 쓴다.
     */
    private static void sqliteLibrary(Object jars) {
        if (!(jars instanceof List<?> list) || list.isEmpty()) return;
        File folder = new File(new File(list.get(0).toString()).getParentFile(), "native");
        if (new File(folder, "sqlitejdbc.dll").isFile()) {
            System.setProperty("org.sqlite.lib.path", folder.getPath());
            System.setProperty("org.sqlite.lib.name", "sqlitejdbc.dll");
        }
    }

    private static final Pattern SQLITE_MESSAGE = Pattern.compile("\\[(SQLITE_\\w+)\\]\\s+.*?\\s\\((.*)\\)", Pattern.DOTALL);

    /** SQLite 드라이버의 오류 글에서 되풀이되는 앞말을 뗀다: `[SQLITE_ERROR] SQL error or missing database (no such table: t)` → `no such table: t`. */
    static String plainSqlite(String message) {
        Matcher found = SQLITE_MESSAGE.matcher(message);
        if (!found.matches() || found.group(2).isBlank()) return message;
        return found.group(1).equals("SQLITE_ERROR") ? found.group(2) : found.group(2) + " (" + found.group(1) + ")";
    }

    /** SQLite: 트랜잭션을 연다. 이미 열려 있으면 그대로 두고 거짓을 돌려준다. */
    private boolean begin() throws SQLException {
        try (Statement statement = conn.createStatement()) {
            statement.execute("BEGIN");
            return true;
        } catch (SQLException err) {
            if (String.valueOf(err.getMessage()).contains("within a transaction")) return false;
            throw err;
        }
    }

    /** SQLite: 지금까지 바뀐 줄 수(되돌린 문장의 것은 세지 않는다). */
    private long changed() throws SQLException {
        try (Statement statement = conn.createStatement(); ResultSet set = statement.executeQuery("SELECT total_changes()")) {
            return set.next() ? set.getLong(1) : 0;
        }
    }

    /** SQLite: COMMIT·ROLLBACK을 보낸다. 열린 트랜잭션이 없으면 할 일이 없다. */
    private void end(String sql) throws SQLException {
        try (Statement statement = conn.createStatement()) {
            statement.execute(sql);
        } catch (SQLException err) {
            if (!String.valueOf(err.getMessage()).contains("no transaction is active")) throw err;
        }
    }

    /**
     * Oracle: 사용자가 ALTER SESSION SET TIME_ZONE으로 세션 시간대를 바꿨을 수 있다. 서버에 물어 화면에 보일 시간대와
     * 드라이버가 아는 시간대를 맞춘다(TIMESTAMP WITH LOCAL TIME ZONE을 이 시간대의 시각으로 보인다). 알아낸 이름을 돌려준다.
     */
    String rezone() {
        if (!oracle) return null;
        try (Statement statement = conn.createStatement(); ResultSet set = statement.executeQuery("SELECT SESSIONTIMEZONE FROM DUAL")) {
            if (!set.next()) return null;
            String name = set.getString(1);
            if (name == null || name.isBlank()) return null;
            ZoneId now = ZoneId.of(name.trim()).normalized();
            if (!now.equals(zone)) {
                zone = now;
                try {
                    Class.forName("oracle.jdbc.OracleConnection", true, loader).getMethod("setSessionTimeZone", String.class).invoke(conn, zoneName(now));
                } catch (ReflectiveOperationException | RuntimeException | LinkageError ignored) {
                    // 드라이버가 모르면 화면에 보일 시간대만 맞춘다.
                }
            }
            return zoneName(now);
        } catch (SQLException | RuntimeException | LinkageError err) {
            return null;
        }
    }

    /**
     * MySQL: 서버가 마지막 답에 실어 보낸 "트랜잭션이 열려 있다" 표시(드라이버가 기억해 둔 것, 서버에 다시 묻지 않는다).
     * 닫혀 있으면 커밋하지 않은 변경이 없다: 실패한 DDL도 하던 일을 커밋하고, 교착 상태는 통째로 되돌린다.
     * 드라이버에서 읽어 내지 못하면 null.
     *
     * SQLite: 드라이버가 알려 주지 않아 BEGIN을 보내 본다. 되면 열린 트랜잭션이 없던 것이라 바로 되돌린다(BEGIN만으로는 파일을
     * 잠그지 않는다). 오류로 끝난 문장이 트랜잭션을 통째로 되돌렸는지(디스크가 가득 찼을 때 등)도 이것으로 안다.
     */
    Boolean inTransaction() {
        if (sqlite) {
            try {
                if (!begin()) return true;
                end("ROLLBACK");
                return false;
            } catch (SQLException | RuntimeException err) {
                return null;
            }
        }
        if (!mysql) return null;
        // 오류로 끝난 문장의 답에는 이 표시가 실려 오지 않는다(드라이버는 그 앞의 값을 기억하고 있다).
        // 테이블을 건드리지 않는 빈 문장을 보내 지금 값을 받는다(이 문장은 트랜잭션을 열지 않는다).
        try (Statement fresh = conn.createStatement()) {
            fresh.execute("DO 0");
        } catch (SQLException | RuntimeException err) {
            return null;
        }
        try {
            // Connector/J 8 이상
            return (Boolean) call(call(call(conn, "getSession"), "getServerSession"), "inTransactionOnServer");
        } catch (ReflectiveOperationException | RuntimeException | LinkageError modern) {
            try {
                // Connector/J 5.1
                return (Boolean) call(call(conn, "getIO"), "inTransactionOnServer");
            } catch (ReflectiveOperationException | RuntimeException | LinkageError old) {
                return null;
            }
        }
    }

    /** 인자 없는 메서드를 이름으로 부른다(드라이버 안쪽의 것이라 공개되지 않았을 수 있다). */
    private static Object call(Object target, String name) throws ReflectiveOperationException {
        if (target == null) throw new NoSuchMethodException(name);
        for (Class<?> type = target.getClass(); type != null; type = type.getSuperclass()) {
            try {
                java.lang.reflect.Method method = type.getDeclaredMethod(name);
                method.setAccessible(true);
                return method.invoke(target);
            } catch (NoSuchMethodException next) {
                // 위 클래스에서 찾는다.
            }
        }
        throw new NoSuchMethodException(name);
    }

    /** 세션 시간대를 맞추고, 실제로 맞춘 이름을 돌려준다. */
    private static String applyZone(Connection conn, ClassLoader loader, ZoneId zone, boolean oracle, boolean mysql, Map<String, Object> answer)
            throws SQLException {
        String name = zoneName(zone);
        try {
            if (oracle) {
                try {
                    // 드라이버도 세션 시간대를 알아야 TIMESTAMP WITH LOCAL TIME ZONE을 읽는다(이 호출이 ALTER SESSION도 한다).
                    Class.forName("oracle.jdbc.OracleConnection", true, loader).getMethod("setSessionTimeZone", String.class).invoke(conn, name);
                    return name;
                } catch (ReflectiveOperationException | RuntimeException | LinkageError err) {
                    // 아래의 문장으로 맞춘다. 서버가 이 시간대를 모르면 거기서 오류가 난다.
                }
                try (Statement statement = conn.createStatement()) {
                    statement.execute("ALTER SESSION SET TIME_ZONE = '" + name + "'");
                }
                return name;
            }
            if (mysql) {
                try (Statement statement = conn.createStatement()) {
                    statement.execute("SET time_zone = '" + name + "'");
                    return name;
                } catch (SQLException first) {
                    if (zone instanceof ZoneOffset) throw first;
                    // 서버에 시간대 이름 표를 넣지 않은 곳이 많다(Windows의 MySQL은 기본이 그렇다): 지금의 시차로 맞춘다.
                    Instant now = Instant.now();
                    String offset = zoneName(zone.getRules().getOffset(now));
                    try (Statement statement = conn.createStatement()) {
                        statement.execute("SET time_zone = '" + offset + "'");
                    }
                    if (zone.getRules().nextTransition(now) != null) {
                        answer.put("zoneNote", "서버가 시간대 이름(" + name + ")을 몰라 지금의 시차 " + offset + "로 맞췄습니다. 서머타임이 바뀌면 다시 접속하세요.");
                    }
                    return offset;
                }
            }
            return null;
        } catch (SQLException err) {
            throw new SQLException("시간대를 " + name + "(으)로 맞추지 못했습니다: " + err.getMessage(), err.getSQLState(), err.getErrorCode(), err);
        }
    }

    /** DB에 적어 보낼 시간대 이름: 지역 이름은 그대로, 시차는 +09:00 꼴. */
    private static String zoneName(ZoneId zone) {
        if (zone instanceof ZoneOffset offset) return offset.getTotalSeconds() == 0 ? "+00:00" : offset.getId();
        return zone.getId();
    }

    private interface Getter<T> {
        T get() throws Exception;
    }

    private static String safe(Getter<String> getter) {
        try {
            return getter.get();
        } catch (Exception | LinkageError err) {
            return null;
        }
    }

    private static Object safeInt(Getter<Integer> getter) {
        try {
            return getter.get();
        } catch (Exception | LinkageError err) {
            return null;
        }
    }

    // ───────────────────────── 취소·닫기 ─────────────────────────

    /** 돌릴 일을 받았다: 번호를 붙인다. 요청을 읽는 스레드에서만 부른다. */
    long issue() {
        long turn = issued + 1;
        issued = turn;
        return turn;
    }

    /** 지금까지 받은 일을 취소한 것으로 적고 그 마지막 번호를 돌려준다. 도는 문장은 `cancel(번호)`가 멈춘다. */
    long stop() {
        long upto = issued;
        stopped = upto;
        return upto;
    }

    private boolean cancelled() {
        return stopped >= current;
    }

    /** 돌고 있는 문장을 멈춘다. */
    void cancel() {
        cancel(stop());
    }

    /** 그 번호까지의 일이 돌고 있으면 멈춘다(서버를 기다릴 수 있어 요청을 읽는 스레드에서는 부르지 않는다). */
    void cancel(long upto) {
        Statement now = running;
        if (now != null && current <= upto) {
            try {
                now.cancel();
            } catch (SQLException | RuntimeException | LinkageError ignored) {
                // 이미 끝났거나 드라이버가 취소를 모른다.
            }
        }
    }

    /**
     * 문장이 막 떠나려는 때에 보낸 취소는 멈출 것이 아직 없어 헛돈다: 조금 뒤에도 그 일이 돌고 있으면 다시 보낸다.
     * Oracle은 하지 않는다: 거듭 보낸 중지 신호가 남아 다음 문장에 걸릴 수 있다.
     */
    void cancelAgain(long upto) {
        if (oracle) return;
        for (long wait : new long[] {200, 800}) {
            try {
                Thread.sleep(wait);
            } catch (InterruptedException stop) {
                return;
            }
            if (running == null || current > upto) return;
            cancel(upto);
        }
    }

    /** 답을 기다리지 않고 접속을 버린다(서버가 하던 일을 되돌린다). 요청을 읽는 스레드에서 부른다. */
    void abort() {
        cancel();
        if (sqlite) {
            // 이 드라이버의 abort는 아무 일도 하지 않는다. 문장을 멈췄으니 일꾼 스레드가 곧 되돌리고 파일을 닫는다.
            try {
                worker.execute(() -> {
                    try {
                        end("ROLLBACK");
                    } catch (SQLException | RuntimeException ignored) {
                        // 닫으면 되돌아간다.
                    }
                    try {
                        conn.close();
                    } catch (SQLException | RuntimeException ignored) {
                        // 버리는 접속이다.
                    }
                });
            } catch (java.util.concurrent.RejectedExecutionException ignored) {
                // 이미 버린 접속이다.
            }
            worker.shutdown();
            return;
        }
        try {
            conn.abort(Runnable::run);
        } catch (SQLException | RuntimeException | LinkageError err) {
            // 옛 드라이버(JDBC 4.0)에는 이 메서드가 없다. close로 닫지는 않는다: Oracle은 닫을 때 하던 일을 커밋한다.
            try {
                if (oracle) Class.forName("oracle.jdbc.OracleConnection", true, loader).getMethod("abort").invoke(conn);
            } catch (ReflectiveOperationException | RuntimeException | LinkageError ignored) {
                // 버리는 접속이다. 프로그램이 끝날 때 소켓이 닫히고 서버가 되돌린다.
            }
        }
        // 기다리던 일은 버리지 않는다: 끊긴 접속에서 바로 실패해 저마다 답을 보낸다(버리면 앱이 답을 끝없이 기다린다).
        worker.shutdown();
    }

    /** 롤백하고 닫는다. 일꾼 스레드에서 부른다. */
    void close() {
        for (Cursor cursor : cursors.values()) release(cursor);
        cursors.clear();
        boolean rolled = false;
        try {
            if (!conn.isClosed()) rollback();
            rolled = true;
        } catch (Throwable ignored) {
            // 끊긴 접속이면 서버가 이미 되돌렸다.
        }
        if (!rolled) {
            // 되돌리지 못한 접속을 얌전히 닫으면 드라이버가 하던 일을 커밋할 수 있다(Oracle): 소켓을 끊어 서버가 되돌리게 한다.
            abort();
            return;
        }
        try {
            conn.close();
        } catch (Throwable ignored) {
            // 닫는 중의 오류는 알릴 곳이 없다. 접속이 남지 않게 소켓을 끊는다.
            abort();
        }
    }

    boolean lost() {
        try {
            return conn.isClosed();
        } catch (SQLException | RuntimeException err) {
            return true;
        }
    }

    // MySQL은 SQL 글로 보낸다: 사용자가 SQL로 자동 커밋을 켠 뒤 START TRANSACTION으로 연 변경은 드라이버의 commit()이
    // "자동 커밋이 켜져 있다"며 거절한다.
    void commit() throws SQLException {
        if (mysql) {
            try (Statement statement = conn.createStatement()) { statement.execute("COMMIT"); }
        } else if (sqlite) {
            end("COMMIT");
        } else {
            conn.commit();
        }
    }

    void rollback() throws SQLException {
        if (mysql) {
            try (Statement statement = conn.createStatement()) { statement.execute("ROLLBACK"); }
        } else if (sqlite) {
            end("ROLLBACK");
        } else {
            conn.rollback();
        }
    }

    // ───────────────────────── 실행 ─────────────────────────

    /**
     * 문장 하나를 돌린다.
     *
     * page: 처음에 보낼 줄 수(0이면 끝까지). keep: 줄이 남으면 결과를 열어 두고 fetch로 이어 읽게 한다.
     * keep이 아니면 서버에 page+1줄까지만 달라고 하고(MySQL은 서버가 거기서 멈춘다) 결과를 닫는다.
     * params: 있으면 `?` 자리에 글자로 묶는다(앱이 만드는 목록 조회에만 쓴다).
     * output: Oracle의 DBMS_OUTPUT에 쌓인 글을 함께 돌려준다.
     * begin: SQLite에서 트랜잭션이 열려 있지 않으면 먼저 연다.
     */
    @SuppressWarnings("unchecked")
    Map<String, Object> exec(Map<String, Object> request, long turn) throws SQLException {
        String sql = Json.need(request, "sql");
        int page = (int) Json.number(request, "page", 500);
        boolean keep = Json.flag(request, "keep");
        // whole: 서버에는 줄 수를 정해 주지 않는다(SELECT … FOR UPDATE는 서버가 읽은 줄만 잠근다). 화면에는 앞의 page줄만 보낸다.
        boolean whole = Json.flag(request, "whole");
        int bound = whole ? Integer.MAX_VALUE : (page <= 0 ? Integer.MAX_VALUE : page);
        Object given = request.get("params");
        List<Object> params = given instanceof List<?> list ? (List<Object>) list : null;
        int limit = page <= 0 ? Integer.MAX_VALUE : page;
        // cell: 칸 하나에서 보낼 글자 수(만드는 글처럼 통째로 봐야 하는 값을 읽을 때 앱이 늘린다).
        int cap = (int) Math.max(1, Json.number(request, "cell", CELL_CHARS));

        current = turn;
        long began = System.nanoTime();
        List<Object> results = new ArrayList<>();
        List<Object> warnings = new ArrayList<>();
        Statement statement = null;
        boolean kept = false;
        boolean finished = false;
        // 이 문장 때문에 연 트랜잭션이다. 문장이 실패하고 바뀐 줄도 없으면 바로 닫는다.
        boolean opened = false;
        long before = 0;
        // 드라이버는 `backup to 파일`·`restore from 파일`을 제 명령으로 알아듣는다(묻지도 않고 DB를 통째로 덮어쓴다).
        // 앞에 빈칸을 두면 알아보지 못하고 SQLite가 문법 오류를 낸다.
        if (sqlite) sql = " " + sql;
        try {
            if (sqlite && Json.flag(request, "begin")) {
                opened = begin();
                if (opened) before = changed();
            }
            boolean rows;
            if (params != null) {
                PreparedStatement prepared = conn.prepareStatement(sql);
                statement = prepared;
                for (int i = 0; i < params.size(); i++) {
                    Object value = params.get(i);
                    prepared.setString(i + 1, value == null ? null : value.toString());
                }
                tune(statement, bound, keep);
                // 다 읽되 쌓아 두지는 않는다(MySQL): 화면에 보낼 줄만 남기고 나머지는 닫을 때 흘려보낸다.
                if (whole && mysql && !keep) statement.setFetchSize(Integer.MIN_VALUE);
                running = statement;
                if (cancelled()) throw new SQLException("실행을 취소했습니다.", "57014"); // 문장이 생기기 전에 온 [중지]
                rows = prepared.execute();
            } else {
                statement = conn.createStatement();
                // `{`로 시작하는 JDBC 줄임 문법을 드라이버가 풀지 않게 한다: 사용자가 친 글을 그대로 보낸다.
                statement.setEscapeProcessing(false);
                tune(statement, bound, keep);
                // 다 읽되 쌓아 두지는 않는다(MySQL): 화면에 보낼 줄만 남기고 나머지는 닫을 때 흘려보낸다.
                if (whole && mysql && !keep) statement.setFetchSize(Integer.MIN_VALUE);
                running = statement;
                if (cancelled()) throw new SQLException("실행을 취소했습니다.", "57014"); // 문장이 생기기 전에 온 [중지]
                rows = statement.execute(sql);
            }
            while (results.size() < MAX_RESULTS) {
                if (rows) {
                    ResultSet set = statement.getResultSet();
                    Col[] cols = cols(set);
                    Map<String, Object> result = new LinkedHashMap<>();
                    result.put("kind", "rows");
                    result.put("columns", columns(set));
                    Page first = read(set, cols, limit, false, cap);
                    result.put("rows", first.rows());
                    result.put("more", first.more());
                    results.add(result);
                    if (first.more() && keep) {
                        result.put("cursor", remember(new Cursor(statement, set, cols, true)));
                        kept = true;
                        break; // 열어 둔 결과가 있으면 그 문장의 다음 결과로 넘어갈 수 없다.
                    }
                    set.close();
                } else {
                    int count = statement.getUpdateCount();
                    if (count == -1) break;
                    Map<String, Object> result = new LinkedHashMap<>();
                    result.put("kind", "count");
                    result.put("count", count);
                    results.add(result);
                }
                rows = statement.getMoreResults();
            }
            collect(warnings, statement.getWarnings());
            finished = true;
        } finally {
            running = null;
            if (statement != null && !kept) quiet(statement);
            if (!finished && whole && mysql && !keep) dropIfStuck();
            if (!finished && opened) undoOpened(before);
        }
        try {
            collect(warnings, conn.getWarnings());
            conn.clearWarnings();
        } catch (SQLException | RuntimeException ignored) {
            // 경고는 덤이다.
        }
        Map<String, Object> answer = new LinkedHashMap<>();
        answer.put("results", results);
        answer.put("warnings", warnings);
        if (Json.flag(request, "output")) answer.put("output", output());
        answer.put("ms", (System.nanoTime() - began) / 1_000_000);
        return answer;
    }

    /**
     * 흘려 받던 결과가 오류나 취소로 끝난 뒤에 부른다. 옛 MySQL 드라이버(8.0.33, 5.1)는 그 결과를 닫지 못한 채 남겨,
     * 그 접속으로는 어떤 문장도(롤백조차) 돌릴 수 없게 된다. 그러면 접속을 버린다: 서버가 하던 일을 되돌리고 잠금을 푼다.
     * 버린 접속은 `lost()`가 참이라, 이 요청의 오류 답에 "끊겼다"는 표시가 실려 화면이 다시 접속하게 한다.
     */
    private void dropIfStuck() {
        try (Statement probe = conn.createStatement()) {
            probe.execute("DO 0");
        } catch (SQLException | RuntimeException stuck) {
            try {
                conn.abort(Runnable::run);
            } catch (SQLException | RuntimeException | LinkageError err) {
                try {
                    conn.close();
                } catch (SQLException | RuntimeException ignored) {
                    // 버리는 접속이다.
                }
            }
        }
    }

    /**
     * SQLite: 실패한 문장 때문에 연 트랜잭션을 닫는다(남겨 두면 바뀐 것도 없이 파일을 잠그고 있게 된다).
     * `INSERT OR FAIL`처럼 실패하기 전까지 바꾼 줄을 남기는 문장이면 그대로 둔다: 커밋할지는 사용자가 정한다.
     */
    private void undoOpened(long before) {
        try {
            if (changed() == before) end("ROLLBACK");
        } catch (SQLException | RuntimeException ignored) {
            // 트랜잭션이 남아 있으면 앱이 상태를 물을 때 드러난다.
        }
    }

    /** Oracle: 쌓여 있는 DBMS_OUTPUT 줄(오류로 끝난 블록, 트리거나 함수가 남긴 것). 없으면 null. */
    String pendingOutput() {
        return oracle ? output() : null;
    }

    private static void tune(Statement statement, int limit, boolean keep) throws SQLException {
        if (keep) {
            statement.setFetchSize(Math.max(10, Math.min(limit, 500)));
        } else if (limit != Integer.MAX_VALUE) {
            statement.setMaxRows(limit + 1); // 한 줄 더 받아 "더 있음"을 안다.
        }
    }

    /** 열어 둔 결과에서 다음 줄들을 읽는다. */
    Map<String, Object> fetch(Map<String, Object> request, long turn) throws SQLException {
        long key = Json.number(request, "cursor", 0);
        int page = (int) Json.number(request, "page", 500);
        Cursor cursor = cursors.get(key);
        if (cursor == null) throw new IllegalStateException("이 결과는 이미 닫혔습니다. 문장을 다시 실행하세요.");
        current = turn;
        Page next;
        try {
            running = cursor.statement;
            next = read(cursor.rows, cursor.cols, page <= 0 ? Integer.MAX_VALUE : page, cursor.pending, CELL_CHARS);
        } catch (SQLException | RuntimeException err) {
            cursors.remove(key);
            release(cursor);
            throw err;
        } finally {
            running = null;
        }
        Map<String, Object> answer = new LinkedHashMap<>();
        answer.put("rows", next.rows());
        answer.put("more", next.more());
        if (next.more()) {
            cursor.pending = true;
        } else {
            cursors.remove(key);
            release(cursor);
        }
        return answer;
    }

    void closeCursor(long key) {
        Cursor cursor = cursors.remove(key);
        if (cursor != null) release(cursor);
    }

    private long remember(Cursor cursor) {
        while (cursors.size() >= MAX_CURSORS) {
            Iterator<Map.Entry<Long, Cursor>> oldest = cursors.entrySet().iterator();
            Cursor dropped = oldest.next().getValue();
            oldest.remove();
            release(dropped);
        }
        long key = nextCursor++;
        cursors.put(key, cursor);
        return key;
    }

    private static void release(Cursor cursor) {
        try {
            cursor.rows.close();
        } catch (SQLException | RuntimeException ignored) {
            // 닫는 중의 오류는 쓸모가 없다.
        }
        quiet(cursor.statement);
    }

    private static void quiet(Statement statement) {
        try {
            statement.close();
        } catch (SQLException | RuntimeException ignored) {
            // 닫는 중의 오류는 쓸모가 없다.
        }
    }

    private static void collect(List<Object> into, SQLWarning warning) {
        while (warning != null && into.size() < MAX_WARNINGS) {
            String message = warning.getMessage();
            if (message != null && !message.isBlank()) into.add(message.strip());
            warning = warning.getNextWarning();
        }
    }

    /** Oracle: DBMS_OUTPUT에 쌓인 줄을 한 번에 꺼낸다. 꺼낼 수 없으면 null. */
    private String output() {
        String block = "DECLARE l VARCHAR2(32767); s INTEGER; b CLOB; "
            + "BEGIN LOOP DBMS_OUTPUT.GET_LINE(l, s); EXIT WHEN s <> 0; b := b || l || CHR(10); END LOOP; ? := b; END;";
        try (CallableStatement call = conn.prepareCall(block)) {
            call.registerOutParameter(1, Types.CLOB);
            call.execute();
            Clob text = call.getClob(1);
            if (text == null) return null;
            long length = text.length();
            return length == 0 ? null : head(text, length, OUTPUT_CHARS);
        } catch (SQLException | RuntimeException | LinkageError err) {
            return null;
        }
    }

    // ───────────────────────── 결과 읽기 ─────────────────────────

    /** 열 하나를 읽는 법: JDBC 자료형, 시간 값을 읽는 길, 초 아래 자릿수(모르면 -1). */
    private record Col(int type, int how, int digits) {}

    private static final int PLAIN = 0;
    /** MySQL의 DATE·TIME·DATETIME·TIMESTAMP: 서버가 보낸 글을 그대로 쓴다. */
    private static final int MYSQL_TIME = 1;
    /** Oracle의 DATE·TIMESTAMP. */
    private static final int ORACLE_STAMP = 2;
    /** Oracle의 TIMESTAMP WITH TIME ZONE. */
    private static final int ORACLE_ZONED = 3;
    /** Oracle의 TIMESTAMP WITH LOCAL TIME ZONE. */
    private static final int ORACLE_LOCAL = 4;
    /** 그 밖의 시간 값: 드라이버가 준 글을 쓴다. */
    private static final int OTHER_TIME = 5;
    /** SQLite의 모든 열: 적어 둔 자료형은 권고일 뿐이고 값마다 종류가 다를 수 있어, 저장된 값의 종류대로 읽는다. */
    private static final int SQLITE = 6;

    private static final int ORACLE_TSTZ = -101;
    private static final int ORACLE_TSLTZ = -102;

    private Col[] cols(ResultSet set) throws SQLException {
        ResultSetMetaData meta = set.getMetaData();
        Col[] cols = new Col[meta.getColumnCount()];
        for (int i = 0; i < cols.length; i++) {
            int at = i + 1;
            if (sqlite) {
                cols[i] = new Col(Types.OTHER, SQLITE, -1);
                continue;
            }
            int type = meta.getColumnType(at);
            int how = PLAIN;
            int digits = -1;
            switch (type) {
                case Types.DATE: case Types.TIME: case Types.TIMESTAMP:
                    if (mysql) {
                        how = MYSQL_TIME;
                        // 서버의 글을 읽지 못했을 때만 쓴다: DATETIME·TIMESTAMP의 길이는 19, 초 아래가 있으면 20 + 자릿수.
                        if (type == Types.TIMESTAMP) digits = Math.max(0, Math.min(6, count(() -> meta.getPrecision(at)) - 20));
                    } else if (oracle && type != Types.TIME) {
                        how = ORACLE_STAMP;
                        // DATE는 초까지, TIMESTAMP(n)은 초 아래 n자리까지 담는다.
                        String name = safe(() -> meta.getColumnTypeName(at));
                        digits = "DATE".equalsIgnoreCase(name) ? 0 : Math.max(0, Math.min(9, count(() -> meta.getScale(at))));
                    } else {
                        how = OTHER_TIME;
                    }
                    break;
                case ORACLE_TSTZ: case ORACLE_TSLTZ:
                    if (oracle) {
                        how = type == ORACLE_TSTZ ? ORACLE_ZONED : ORACLE_LOCAL;
                        digits = Math.max(0, Math.min(9, count(() -> meta.getScale(at))));
                    } else {
                        how = OTHER_TIME;
                    }
                    break;
                case Types.TIME_WITH_TIMEZONE: case Types.TIMESTAMP_WITH_TIMEZONE:
                    how = OTHER_TIME;
                    break;
                default:
                    break;
            }
            cols[i] = new Col(type, how, digits);
        }
        return cols;
    }

    private static int count(Getter<Integer> getter) {
        try {
            Integer value = getter.get();
            return value == null ? 0 : value;
        } catch (Exception | LinkageError err) {
            return 0;
        }
    }

    private static final Pattern MYSQL_CLOCK =
        Pattern.compile("\\d{4}-\\d{2}-\\d{2}( \\d{2}:\\d{2}:\\d{2}(\\.\\d{1,6})?)?|-?\\d{2,3}:\\d{2}:\\d{2}(\\.\\d{1,6})?");
    private static final Pattern CLOCK = Pattern.compile("(.*?\\d{1,3}:\\d{2}:\\d{2})(?:\\.(\\d+))?(.*)", Pattern.DOTALL);

    /**
     * 시간 값을 글로 읽는다. 자료형이 담는 단위까지 다 보인다: 초 아래가 0이어도 자릿수만큼 0을 채우고,
     * 드라이버가 PC의 시간대로 바꾸다 값이 달라지는 일이 없게 읽는다.
     */
    private String temporal(ResultSet set, int index, Col col) throws SQLException {
        switch (col.how()) {
            case MYSQL_TIME: {
                // 서버는 열의 자릿수대로 적어 보낸다(2026-12-09 10:00:00.000). 드라이버의 getString은 끝의 0을 떼고,
                // 옛 드라이버는 java.sql.Time·Timestamp를 거치며 24시간을 넘는 TIME을 읽지 못하거나 시각을 옮긴다.
                byte[] raw = null;
                boolean read = false;
                try {
                    raw = set.getBytes(index);
                    read = true;
                } catch (SQLException | RuntimeException | LinkageError ignored) {
                    // 아래에서 드라이버의 글로 읽는다.
                }
                if (read) {
                    if (raw == null) return null;
                    String text = new String(raw, StandardCharsets.ISO_8859_1);
                    if (MYSQL_CLOCK.matcher(text).matches()) return text;
                }
                break;
            }
            case ORACLE_STAMP: {
                // 이 프로그램의 시간대는 UTC라(Main) 없는 시각이 없다: 드라이버가 만든 값의 날짜·시각이 DB의 것과 같다.
                Timestamp stamp = set.getTimestamp(index);
                return stamp == null ? null : fraction(stamp.toString(), col.digits());
            }
            case ORACLE_ZONED:
                try {
                    ZonedDateTime at = set.getObject(index, ZonedDateTime.class);
                    if (at == null) return null;
                    return fraction(clock(at.toLocalDateTime()), col.digits()) + " " + zoneName(at.getZone());
                } catch (SQLException | RuntimeException | LinkageError old) {
                    // 옛 드라이버(JDBC 4.1 이하)는 이 자료형을 모른다: 드라이버의 글로 읽는다.
                }
                break;
            case ORACLE_LOCAL:
                try {
                    OffsetDateTime at = set.getObject(index, OffsetDateTime.class);
                    if (at == null) return null;
                    return fraction(clock(at.atZoneSameInstant(zone).toLocalDateTime()), col.digits());
                } catch (SQLException | RuntimeException | LinkageError old) {
                    // 위와 같다.
                }
                break;
            default:
                break;
        }
        String text = set.getString(index);
        return text == null ? null : fraction(text, col.digits());
    }

    private static String clock(LocalDateTime at) {
        return String.format("%04d-%02d-%02d %02d:%02d:%02d.%09d",
            at.getYear(), at.getMonthValue(), at.getDayOfMonth(), at.getHour(), at.getMinute(), at.getSecond(), at.getNano());
    }

    /**
     * 초 아래를 자릿수에 맞춘다: 모자라면 0을 채우고, 자릿수를 넘는 끝의 0만 뗀다(0이 아닌 숫자는 버리지 않는다).
     * 자릿수를 모르면(-1) 옛 드라이버가 붙이는 ".0"만 뗀다.
     */
    static String fraction(String text, int digits) {
        if (digits < 0) return text.endsWith(".0") ? text.substring(0, text.length() - 2) : text;
        Matcher found = CLOCK.matcher(text);
        if (!found.matches()) return text;
        String part = found.group(2) == null ? "" : found.group(2);
        int end = part.length();
        while (end > digits && part.charAt(end - 1) == '0') end--;
        StringBuilder out = new StringBuilder(found.group(1));
        if (end > 0 || digits > 0) {
            out.append('.').append(part, 0, end);
            for (int i = end; i < digits; i++) out.append('0');
        }
        return out.append(found.group(3)).toString();
    }

    private List<Object> columns(ResultSet set) throws SQLException {
        ResultSetMetaData meta = set.getMetaData();
        List<Object> columns = new ArrayList<>();
        for (int i = 1; i <= meta.getColumnCount(); i++) {
            Map<String, Object> column = new LinkedHashMap<>();
            column.put("name", meta.getColumnLabel(i));
            String typeName;
            try {
                typeName = meta.getColumnTypeName(i);
            } catch (SQLException | RuntimeException err) {
                typeName = null;
            }
            column.put("type", typeName);
            column.put("kind", sqlite ? sqliteKind(typeName) : kind(meta.getColumnType(i)));
            columns.add(column);
        }
        return columns;
    }

    /** SQLite: 적어 둔 자료형의 이름으로 갈래를 정한다(SQLite가 자료형을 읽는 규칙과 같은 낱말을 본다). */
    private static String sqliteKind(String typeName) {
        String name = typeName == null ? "" : typeName.toUpperCase(java.util.Locale.ROOT);
        if (name.contains("CHAR") || name.contains("CLOB") || name.contains("TEXT")) return "s";
        if (name.contains("BLOB")) return "b";
        if (name.contains("DATE") || name.contains("TIME")) return "t";
        for (String part : new String[] {"INT", "REAL", "FLOA", "DOUB", "NUM", "DEC"}) {
            if (name.contains(part)) return "n";
        }
        return "s";
    }

    /** 화면이 칸을 맞추는 데 쓰는 갈래: n 숫자, t 날짜·시각, b 바이트, s 그 밖. */
    private static String kind(int type) {
        switch (type) {
            case Types.TINYINT: case Types.SMALLINT: case Types.INTEGER: case Types.BIGINT:
            case Types.FLOAT: case Types.REAL: case Types.DOUBLE: case Types.NUMERIC: case Types.DECIMAL:
                return "n";
            case Types.DATE: case Types.TIME: case Types.TIMESTAMP:
            case Types.TIME_WITH_TIMEZONE: case Types.TIMESTAMP_WITH_TIMEZONE:
            case -101: case -102: // Oracle TIMESTAMP WITH [LOCAL] TIME ZONE
                return "t";
            case Types.BINARY: case Types.VARBINARY: case Types.LONGVARBINARY: case Types.BLOB:
                return "b";
            default:
                return "s";
        }
    }

    private Page read(ResultSet set, Col[] cols, int limit, boolean pending, int cap) throws SQLException {
        List<Object> rows = new ArrayList<>();
        long budget = PAGE_BUDGET;
        boolean more = false;
        boolean have = pending || set.next();
        while (have) {
            if (rows.size() >= limit) {
                more = true; // set은 아직 보내지 않은 줄에 서 있다.
                break;
            }
            if (cancelled()) throw new SQLException("실행을 취소했습니다.", "57014");
            List<Object> row = new ArrayList<>(cols.length);
            for (int i = 0; i < cols.length; i++) {
                Object value = cell(set, i + 1, cols[i], budget > 0 || cap > CELL_CHARS ? cap : CELL_CHARS_TIGHT);
                budget -= weight(value);
                row.add(value);
            }
            rows.add(row);
            have = set.next();
        }
        return new Page(rows, more);
    }

    private static long weight(Object value) {
        if (value instanceof String s) return s.length();
        if (value instanceof Map<?, ?> map) {
            Object text = map.get("s");
            if (text == null) text = map.get("x");
            return text == null ? 16 : text.toString().length();
        }
        return 4;
    }

    /**
     * 칸 하나를 화면에 보낼 값으로 바꾼다: null, 글자, 잘린 글자 {s, n}(n은 전체 글자 수),
     * 바이트 {x, n}(x는 앞부분의 16진수, n은 전체 바이트 수), 읽지 못한 칸 {e}.
     */
    private Object cell(ResultSet set, int index, Col col, int cap) {
        try {
            if (col.how() == SQLITE) {
                // 바이트로 저장된 값만 byte[]로 온다. 나머지는 SQLite가 적는 글 그대로 읽는다(드라이버의 날짜·숫자 변환을 거치지 않는다).
                if (set.getObject(index) instanceof byte[] bytes) return binary(bytes, bytes.length);
                String text = set.getString(index);
                return text == null ? null : clip(text, cap);
            }
            if (col.how() != PLAIN) return temporal(set, index, col);
            switch (col.type()) {
                case Types.BLOB: {
                    Blob blob = set.getBlob(index);
                    if (blob == null) return null;
                    long length = blob.length();
                    byte[] head = length == 0 ? new byte[0] : blob.getBytes(1, (int) Math.min(length, BINARY_PREVIEW));
                    free(blob);
                    return binary(head, length);
                }
                case Types.BINARY: case Types.VARBINARY: case Types.LONGVARBINARY: {
                    byte[] all = set.getBytes(index);
                    return all == null ? null : binary(all, all.length);
                }
                case Types.BIT: {
                    byte[] bits = set.getBytes(index);
                    if (bits == null) return null;
                    return bits.length == 0 ? "" : new BigInteger(1, bits).toString();
                }
                case Types.CLOB: case Types.NCLOB: {
                    Clob clob = set.getClob(index);
                    if (clob == null) return null;
                    long length = clob.length();
                    String head = length == 0 ? "" : head(clob, length, cap);
                    free(clob);
                    return length > head.length() ? clipped(head, length) : head;
                }
                case Types.NUMERIC: case Types.DECIMAL: {
                    BigDecimal number = set.getBigDecimal(index);
                    return number == null ? null : number.toPlainString();
                }
                default: {
                    String text = set.getString(index);
                    return text == null ? null : clip(text, cap);
                }
            }
        } catch (SQLException | RuntimeException | LinkageError first) {
            try {
                Object value = set.getObject(index);
                return value == null ? null : clip(String.valueOf(value), cap);
            } catch (SQLException | RuntimeException | LinkageError second) {
                return Map.of("e", String.valueOf(first.getMessage()));
            }
        }
    }

    private static void free(Object lob) {
        try {
            if (lob instanceof Blob blob) blob.free();
            else if (lob instanceof Clob clob) clob.free();
        } catch (SQLException | RuntimeException | LinkageError ignored) {
            // 옛 드라이버에는 free가 없다.
        }
    }

    private static Object clip(String text, int cap) {
        return text.length() > cap ? clipped(even(text.substring(0, cap)), text.length()) : text;
    }

    /** CLOB의 앞 cap글자. */
    private static String head(Clob clob, long length, int cap) throws SQLException {
        String head = clob.getSubString(1, (int) Math.min(length, cap));
        return length > cap ? even(head) : head;
    }

    /** 잘라 낸 글의 끝에 남은 반쪽 글자를 뗀다(이모지처럼 두 자로 적는 글자의 가운데서 잘렸을 때). */
    private static String even(String head) {
        int last = head.length() - 1;
        return last >= 0 && Character.isHighSurrogate(head.charAt(last)) ? head.substring(0, last) : head;
    }

    private static Object clipped(String head, long total) {
        Map<String, Object> value = new LinkedHashMap<>();
        value.put("s", head);
        value.put("n", total);
        return value;
    }

    private static Object binary(byte[] bytes, long total) {
        Map<String, Object> value = new LinkedHashMap<>();
        value.put("x", hex(bytes, Math.min(bytes.length, BINARY_PREVIEW)));
        value.put("n", total);
        return value;
    }

    private static final char[] HEX = "0123456789ABCDEF".toCharArray();

    private static String hex(byte[] bytes, int count) {
        char[] out = new char[count * 2];
        for (int i = 0; i < count; i++) {
            out[i * 2] = HEX[(bytes[i] >> 4) & 15];
            out[i * 2 + 1] = HEX[bytes[i] & 15];
        }
        return new String(out);
    }

    // ───────────────────────── 파일로 내보내기 ─────────────────────────

    /**
     * 조회 결과 전체를 CSV 파일(UTF-8, BOM)로 쓴다. 줄을 메모리에 쌓지 않는다.
     * stream: MySQL에서 서버가 줄을 흘려보내게 한다(그렇지 않으면 드라이버가 결과를 통째로 메모리에 올린다).
     * 실패하거나 취소하면 쓰던 파일을 지운다.
     */
    Map<String, Object> export(Map<String, Object> request, long turn) throws SQLException, IOException {
        String sql = Json.need(request, "sql");
        File target = new File(Json.need(request, "path"));
        // 옆의 임시 파일에 다 쓴 뒤 제 이름으로 옮긴다: 조회가 실패하거나 취소해도 이미 있던 파일을 잃지 않는다.
        File file = new File(target.getPath() + ".part");
        current = turn;
        long began = System.nanoTime();
        long count = 0;
        boolean done = false;
        Statement statement = conn.createStatement();
        try {
            statement.setEscapeProcessing(false);
            statement.setFetchSize(Json.flag(request, "stream") ? Integer.MIN_VALUE : 1000);
            running = statement;
            if (cancelled()) throw new SQLException("내보내기를 취소했습니다.", "57014"); // 문장이 생기기 전에 온 [중지]
            try (ResultSet set = statement.executeQuery(sql);
                 Writer out = new BufferedWriter(new OutputStreamWriter(new FileOutputStream(file), StandardCharsets.UTF_8), 1 << 16)) {
                ResultSetMetaData meta = set.getMetaData();
                Col[] cols = cols(set);
                out.write('﻿');
                for (int i = 1; i <= cols.length; i++) {
                    if (i > 1) out.write(',');
                    csv(out, meta.getColumnLabel(i));
                }
                out.write("\r\n");
                while (set.next()) {
                    if (cancelled()) {
                        // 흘려 받는 결과는 닫을 때 남은 줄을 다 읽는다: 먼저 서버의 문장을 멈춘다.
                        try {
                            statement.cancel();
                        } catch (SQLException | RuntimeException ignored) {
                            // 이미 멈췄다.
                        }
                        throw new SQLException("내보내기를 취소했습니다.", "57014");
                    }
                    for (int i = 1; i <= cols.length; i++) {
                        if (i > 1) out.write(',');
                        csv(out, whole(set, i, cols[i - 1]));
                    }
                    out.write("\r\n");
                    count++;
                }
            }
            try {
                java.nio.file.Files.move(file.toPath(), target.toPath(), java.nio.file.StandardCopyOption.REPLACE_EXISTING);
            } catch (IOException held) {
                throw new IllegalStateException("파일을 쓰지 못했습니다. 다른 프로그램이 그 파일을 열고 있는지 확인하세요: " + target.getName());
            }
            done = true;
        } finally {
            running = null;
            quiet(statement);
            if (!done) {
                file.delete();
                if (mysql && Json.flag(request, "stream")) dropIfStuck();
            }
        }
        Map<String, Object> answer = new LinkedHashMap<>();
        answer.put("rows", count);
        answer.put("bytes", target.length());
        answer.put("ms", (System.nanoTime() - began) / 1_000_000);
        return answer;
    }

    /** 내보낼 칸의 글 전체. NULL은 빈 칸, 바이트는 0x로 시작하는 16진수. */
    private String whole(ResultSet set, int index, Col col) throws SQLException {
        if (col.how() == SQLITE) return set.getObject(index) instanceof byte[] bytes ? "0x" + hex(bytes, bytes.length) : set.getString(index);
        if (col.how() != PLAIN) return temporal(set, index, col);
        switch (col.type()) {
            case Types.BLOB: case Types.BINARY: case Types.VARBINARY: case Types.LONGVARBINARY: {
                byte[] all = set.getBytes(index);
                return all == null ? null : "0x" + hex(all, all.length);
            }
            case Types.BIT: {
                byte[] bits = set.getBytes(index);
                if (bits == null) return null;
                return bits.length == 0 ? "" : new BigInteger(1, bits).toString();
            }
            case Types.NUMERIC: case Types.DECIMAL: {
                BigDecimal number = set.getBigDecimal(index);
                return number == null ? null : number.toPlainString();
            }
            default:
                return set.getString(index);
        }
    }

    private static void csv(Writer out, String text) throws IOException {
        if (text == null) return;
        boolean quote = text.isEmpty() || text.charAt(0) == ' ' || text.charAt(text.length() - 1) == ' ';
        for (int i = 0; i < text.length() && !quote; i++) {
            char c = text.charAt(i);
            quote = c == ',' || c == '"' || c == '\n' || c == '\r';
        }
        if (!quote) {
            out.write(text);
            return;
        }
        out.write('"');
        for (int i = 0; i < text.length(); i++) {
            char c = text.charAt(i);
            if (c == '"') out.write('"');
            out.write(c);
        }
        out.write('"');
    }
}
