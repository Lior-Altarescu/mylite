// Compare database/sql results using a private socket or a loopback endpoint.
package main

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"time"

	"github.com/go-sql-driver/mysql"
)

func check(err error) {
	if err != nil {
		panic(err)
	}
}

func main() {
	var endpoint struct {
		User, Password, Host string
		Port                 int
		Socket               string `json:"unix_socket"`
	}
	check(json.Unmarshal([]byte(os.Getenv("DRIVER_OPTIONS")), &endpoint))
	cfg := mysql.NewConfig()
	cfg.User, cfg.Passwd = endpoint.User, endpoint.Password
	cfg.Net, cfg.Addr = "tcp", fmt.Sprintf("%s:%d", endpoint.Host, endpoint.Port)
	if endpoint.Socket != "" {
		cfg.Net, cfg.Addr = "unix", endpoint.Socket
	}
	cfg.ParseTime = true
	cfg.MultiStatements = true
	cfg.ReadTimeout = 5 * time.Second
	cfg.WriteTimeout = 5 * time.Second
	connector, err := mysql.NewConnector(cfg)
	check(err)
	db := sql.OpenDB(connector)
	defer db.Close()
	db.SetMaxOpenConns(1)
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	check(db.PingContext(ctx))
	out := map[string]any{}
	var first, last uint64
	check(db.QueryRowContext(ctx, "SELECT CONNECTION_ID()").Scan(&first))
	_, err = db.ExecContext(ctx, "CREATE DATABASE go_fixture; USE go_fixture; CREATE TABLE entries (id BIGINT UNSIGNED AUTO_INCREMENT PRIMARY KEY, label VARCHAR(80), amount DECIMAL(9,2) NOT NULL, recorded DATETIME(6), payload VARBINARY(20))")
	check(err)
	insert, err := db.PrepareContext(ctx, "INSERT INTO entries(label,amount,recorded,payload) VALUES(?,?,?,?)")
	check(err)
	defer insert.Close()
	stamp := time.Date(2025, 2, 3, 4, 5, 6, 123456000, time.UTC)
	for i, label := range []any{"O'Reilly 🌎", nil} {
		res, err := insert.ExecContext(ctx, label, "12.30", stamp, []byte{0, 255, 65})
		check(err)
		id, err := res.LastInsertId()
		check(err)
		count, err := res.RowsAffected()
		check(err)
		out[fmt.Sprintf("insert%d", i)] = []int64{id, count}
	}
	tx, err := db.BeginTx(ctx, &sql.TxOptions{Isolation: sql.LevelReadCommitted})
	check(err)
	_, err = tx.ExecContext(ctx, "DELETE FROM entries WHERE id=?", 2)
	check(err)
	check(tx.Rollback())
	tx, err = db.BeginTx(ctx, nil)
	check(err)
	_, err = tx.ExecContext(ctx, "UPDATE entries SET amount=? WHERE id=?", "23.45", 1)
	check(err)
	check(tx.Commit())
	rows, err := db.QueryContext(ctx, "SELECT id,label,amount,recorded,payload FROM entries WHERE id>=? ORDER BY id", 1)
	check(err)
	cols, err := rows.ColumnTypes()
	check(err)
	for _, c := range cols {
		nullable, ok := c.Nullable()
		precision, scale, decimal := c.DecimalSize()
		out[c.Name()] = []any{c.DatabaseTypeName(), c.ScanType().String(), nullable, ok, precision, scale, decimal}
	}
	for rows.Next() {
		var id uint64
		var label sql.NullString
		var amount string
		var recorded time.Time
		var payload []byte
		check(rows.Scan(&id, &label, &amount, &recorded, &payload))
		out[fmt.Sprintf("row%d", id)] = []any{label, amount, recorded, payload}
	}
	check(rows.Err())
	check(rows.Close())
	_, err = db.ExecContext(ctx, "INSERT INTO entries(id,amount) VALUES (?,?)", 1, "10.00")
	var duplicate *mysql.MySQLError
	if !errors.As(err, &duplicate) || duplicate.Number != 1062 {
		panic(fmt.Sprintf("expected duplicate key, got %v", err))
	}
	out["duplicate"] = string(duplicate.SQLState[:])
	sets, err := db.QueryContext(ctx, "SELECT 1; SELECT 2")
	check(err)
	var values []int
	for {
		for sets.Next() {
			var n int
			check(sets.Scan(&n))
			values = append(values, n)
		}
		check(sets.Err())
		if !sets.NextResultSet() {
			break
		}
	}
	check(sets.Err())
	check(sets.Close())
	out["batch"] = values
	check(db.QueryRowContext(ctx, "SELECT CONNECTION_ID()").Scan(&last))
	out["reused"] = first == last
	tx, err = db.BeginTx(ctx, &sql.TxOptions{ReadOnly: true})
	check(err)
	_, err = tx.ExecContext(ctx, "DELETE FROM entries")
	var readonly *mysql.MySQLError
	if !errors.As(err, &readonly) || readonly.Number != 1792 {
		panic(fmt.Sprintf("expected read-only failure, got %v", err))
	}
	out["readonly"] = string(readonly.SQLState[:])
	check(tx.Rollback())
	orm(ctx, db, out)
	check(json.NewEncoder(os.Stdout).Encode(out))
}
