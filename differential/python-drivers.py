"""Run the same DB-API and ORM workflow on two disposable servers."""
import json
import os
from decimal import Decimal

import pymysql
from sqlalchemy import Integer, Numeric, String, create_engine, inspect, select
from sqlalchemy.orm import DeclarativeBase, Session, mapped_column

options = json.loads(os.environ["DRIVER_OPTIONS"])
options.update(charset="utf8mb4", read_timeout=5, write_timeout=5)
result = {}
with pymysql.connect(**options) as db:
    with db.cursor() as cur:
        cur.execute("CREATE DATABASE python_fixture")
        db.select_db("python_fixture")
        cur.execute("CREATE TABLE direct (id INT PRIMARY KEY AUTO_INCREMENT, label VARCHAR(80))")
        cur.executemany("INSERT INTO direct(label) VALUES (%s)", [("O'Reilly ☀",), (None,)])
        result["batch"] = [cur.rowcount, cur.lastrowid]
        db.commit()
        cur.execute("DELETE FROM direct")
        db.rollback()
        cur.execute("SELECT id,label FROM direct ORDER BY id")
        result["rollback"] = cur.fetchall()
        try:
            cur.execute("INSERT INTO direct(id) VALUES (1)")
        except pymysql.err.IntegrityError as exc:
            result["duplicate"] = exc.args[0]
        else:
            raise AssertionError("duplicate key accepted")
        db.rollback()
        db.ping(reconnect=False)


class Base(DeclarativeBase):
    pass


class Item(Base):
    __tablename__ = "items"
    id = mapped_column(Integer, primary_key=True)
    label = mapped_column(String(80), nullable=False)
    price = mapped_column(Numeric(9, 2), nullable=False)


options["database"] = "python_fixture"
engine = create_engine("mysql+pymysql://", connect_args=options, pool_pre_ping=True)
try:
    Base.metadata.create_all(engine)
    with Session(engine) as session:
        item = Item(label="pen", price=Decimal("2.30"))
        session.add(item)
        session.commit()
        result["generated"] = [item.id, item.label, str(item.price)]
        item.price += Decimal("1.00")
        session.commit()
        result["updated"] = str(session.scalars(select(Item)).one().price)
    result["tables"] = sorted(inspect(engine).get_table_names())
    result["primary_key"] = inspect(engine).get_pk_constraint("items")["constrained_columns"]
    result["columns"] = [
        [c["name"], str(c["type"]), c["nullable"]]
        for c in inspect(engine).get_columns("items")
    ]
    Base.metadata.drop_all(engine)
finally:
    engine.dispose()
print(json.dumps(result))
