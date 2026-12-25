import java.math.BigDecimal;
import com.mysql.cj.jdbc.MysqlConnectionPoolDataSource;
import javax.sql.PooledConnection;
import java.sql.*;
import java.time.LocalDateTime;
import java.util.Arrays;
import java.util.Properties;

class JdbcProbe {
    public static void main(String[] args) throws SQLException {
        Properties props = new Properties();
        props.setProperty("user", "root");
        props.setProperty("password", System.getenv("JDBC_PASSWORD"));
        props.setProperty("sslMode", "DISABLED");
        props.setProperty("allowPublicKeyRetrieval", "true");
        props.setProperty("useServerPrepStmts", "true");
        props.setProperty("emulateUnsupportedPstmts", "false");
        props.setProperty("socketTimeout", "5000");
        props.setProperty("useCursorFetch", "true");
        props.setProperty("allowMultiQueries", "true");
        try (Connection db = DriverManager.getConnection("jdbc:mysql://127.0.0.1:" + args[0] + "/jdbc_test", props);
             Statement sql = db.createStatement()) {
            sql.execute("CREATE TABLE orders (id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(60), amount DECIMAL(8,2), placed DATETIME(6), KEY by_name(name,id))");
            sql.execute("CREATE TABLE line_items (order_id INT, CONSTRAINT order_fk FOREIGN KEY (order_id) REFERENCES orders(id) ON DELETE CASCADE)");
            db.setTransactionIsolation(Connection.TRANSACTION_READ_COMMITTED);
            db.setAutoCommit(false);
            try (PreparedStatement stmt = db.prepareStatement(
                    "INSERT INTO orders(name, amount, placed) VALUES(?,?,?)", Statement.RETURN_GENERATED_KEYS)) {
                for (String name : new String[]{"Earl's tea ☕", null}) {
                    stmt.setString(1, name);
                    stmt.setBigDecimal(2, new BigDecimal("42.10"));
                    stmt.setObject(3, LocalDateTime.parse("2025-06-10T12:34:56.123456"));
                    stmt.addBatch();
                }
                System.out.println(Arrays.toString(stmt.executeBatch()));
                try (ResultSet keys = stmt.getGeneratedKeys()) {
                    while (keys.next()) System.out.println("key " + keys.getLong(1));
                }
            }
            Savepoint point = db.setSavepoint("before_delete");
            sql.executeUpdate("DELETE FROM orders");
            db.rollback(point);
            db.releaseSavepoint(point);
            db.commit();
            db.setAutoCommit(true);
            try (PreparedStatement stmt = db.prepareStatement(
                    "SELECT id,name,amount,placed FROM orders WHERE id>=? ORDER BY id")) {
                stmt.setInt(1, 1);
                for (int fetchSize : new int[]{0, 1}) {
                    stmt.setFetchSize(fetchSize);
                    int count = 0;
                    try (ResultSet rs = stmt.executeQuery()) {
                        while (rs.next()) {
                            System.out.println(rs.getInt(1) + " " + rs.getString(2)
                                    + " " + rs.getBigDecimal(3) + " " + rs.getObject(4, LocalDateTime.class));
                            count++;
                        }
                    }
                    if (count != 2) throw new AssertionError("Unexpected row count " + count);
                }
            }
            boolean rows = sql.execute("SELECT COUNT(*) FROM orders; SELECT SUM(amount) FROM orders");
            while (rows) {
                try (ResultSet rs = sql.getResultSet()) {
                    while (rs.next()) System.out.println("aggregate " + rs.getString(1));
                }
                rows = sql.getMoreResults();
            }
        }
        pooled(args[0], props);
        try (Connection db = DriverManager.getConnection("jdbc:mysql://127.0.0.1:" + args[0] + "/jdbc_test", props)) {
            DatabaseMetaData meta = db.getMetaData();
            try (ResultSet rs = meta.getPrimaryKeys("jdbc_test", null, "orders")) {
                while (rs.next()) System.out.println("primary " + rs.getString("COLUMN_NAME") + " " + rs.getShort("KEY_SEQ"));
            }
            try (ResultSet rs = meta.getTables("jdbc_test", null, "ord%", new String[]{"TABLE"})) {
                while (rs.next()) System.out.println("table " + rs.getString("TABLE_NAME") + " " + rs.getString("TABLE_TYPE"));
            }
            try (ResultSet rs = meta.getImportedKeys("jdbc_test", null, "line_items")) {
                while (rs.next()) System.out.println("foreign " + rs.getString("FK_NAME") + " " + rs.getString("PKTABLE_NAME")
                        + " " + rs.getString("FKCOLUMN_NAME") + " " + rs.getShort("DELETE_RULE"));
            }
            try (ResultSet rs = meta.getIndexInfo("jdbc_test", null, "orders", false, false)) {
                while (rs.next()) System.out.println("index " + rs.getString("INDEX_NAME") + " "
                        + rs.getString("COLUMN_NAME") + " " + rs.getString("ASC_OR_DESC") + " " + rs.getBoolean("NON_UNIQUE"));
            }
            try (ResultSet rs = meta.getColumns("jdbc_test", null, "orders", "%")) {
                while (rs.next()) System.out.println("column " + rs.getString("COLUMN_NAME")
                        + " " + rs.getString("TYPE_NAME") + " " + rs.getInt("COLUMN_SIZE") + " " + rs.getString("IS_AUTOINCREMENT"));
            }
        }
    }

    static void pooled(String port, Properties props) throws SQLException {
        MysqlConnectionPoolDataSource source = new MysqlConnectionPoolDataSource();
        source.setURL("jdbc:mysql://127.0.0.1:" + port + "/jdbc_test?sslMode=DISABLED&allowPublicKeyRetrieval=true&socketTimeout=5000");
        PooledConnection pool = source.getPooledConnection(props.getProperty("user"), props.getProperty("password"));
        try {
            long id;
            try (Connection first = pool.getConnection(); Statement sql = first.createStatement()) {
                try (ResultSet rs = sql.executeQuery("SELECT CONNECTION_ID()")) {
                    rs.next();
                    id = rs.getLong(1);
                }
                sql.execute("SET @borrower = 1");
                first.setAutoCommit(false);
                sql.executeUpdate("DELETE FROM orders");
            }
            try (Connection next = pool.getConnection(); Statement sql = next.createStatement()) {
                try (ResultSet rs = sql.executeQuery("SELECT CONNECTION_ID(), @borrower, @@autocommit")) {
                    rs.next();
                    System.out.println("reused " + (id == rs.getLong(1)) + " " + rs.getObject(2) + " " + rs.getBoolean(3));
                }
                try (ResultSet rs = sql.executeQuery("SELECT COUNT(*) FROM orders")) {
                    rs.next();
                    System.out.println("after rollback " + rs.getInt(1));
                }
            }
        } finally {
            pool.close();
        }
    }
}
