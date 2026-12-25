package main

import (
	"context"
	"database/sql"
	"log"
	"os"

	dialect "gorm.io/driver/mysql"
	"gorm.io/gorm"
	"gorm.io/gorm/logger"
)

type Product struct {
	ID    uint64
	Code  string `gorm:"size:32;not null;uniqueIndex"`
	Stock int    `gorm:"not null;default:0;comment:items available"`
}

func orm(ctx context.Context, db *sql.DB, out map[string]any) {
	trace := logger.New(log.New(os.Stderr, "", 0), logger.Config{LogLevel: logger.Error})
	engine, err := gorm.Open(dialect.New(dialect.Config{Conn: db}), &gorm.Config{Logger: trace})
	check(err)
	g := engine.WithContext(ctx)
	check(g.AutoMigrate(&Product{}))
	product := Product{Code: "tea", Stock: 4}
	check(g.Create(&product).Error)
	check(g.Model(&product).Update("stock", gorm.Expr("stock + ?", 3)).Error)
	var got Product
	check(g.Where("code = ?", "tea").First(&got).Error)
	out["product"] = got
	check(g.AutoMigrate(&Product{}))
	var after Product
	check(g.First(&after, product.ID).Error)
	if after != got {
		panic("repeated migration changed product")
	}
	columns, err := g.Migrator().ColumnTypes(&Product{})
	check(err)
	for _, column := range columns {
		comment, _ := column.Comment()
		out["column_"+column.Name()] = []string{column.DatabaseTypeName(), comment}
	}
	check(g.Migrator().DropTable(&Product{}))
}
