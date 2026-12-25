// Reconstruct only additive schema changes. Never pass arbitrary Query event
// text to the connection, even when the caller opts into schema replay.
function requireDdl(ok) {
  if (!ok) throw Error("Binary log import: unsupported DDL or schema mismatch");
}

export function migration(text, database, schema) {
  requireDdl(text.length <= 65536 && /^[A-Za-z0-9_$]{1,64}$/.test(schema));
  const tokens =
    text
      .match(/\s+|'(?:''|[^'\\])*'|`[A-Za-z0-9_$]{1,64}`|[A-Za-z0-9_$]+|[(),.=]|[^]/g)
      ?.filter((token) => !/^\s+$/.test(token)) ?? [];
  let offset = 0;
  function take(word) {
    if (tokens[offset]?.toUpperCase() !== word) return false;
    offset++;
    return true;
  }
  function expect(word) {
    requireDdl(take(word));
  }
  function name() {
    const token = tokens[offset++];
    requireDdl(token && /^`?[A-Za-z0-9_$]{1,64}`?$/.test(token));
    return token.replaceAll("`", "");
  }
  function identifier() {
    return "`" + name() + "`";
  }
  function table() {
    const first = name();
    const qualified = take(".");
    requireDdl((qualified ? first : database) === schema);
    return "`" + schema + "`.`" + (qualified ? name() : first) + "`";
  }
  function list(item) {
    expect("(");
    const values = [item()];
    while (take(",")) values.push(item());
    expect(")");
    return "(" + values.join(", ") + ")";
  }
  function number() {
    const token = tokens[offset++];
    requireDdl(token && /^\d{1,20}$/.test(token));
    return token;
  }
  function member() {
    const token = tokens[offset++];
    requireDdl(token && /^'(?:''|[^'\\\0])*'$/.test(token));
    return token;
  }
  function indexField() {
    const field = identifier();
    if (!take("(")) return field;
    const size = number();
    expect(")");
    return field + "(" + size + ")";
  }
  function indexFields() {
    return list(indexField) + (take("INVISIBLE") ? " INVISIBLE" : "");
  }
  function index() {
    const unique = take("UNIQUE");
    requireDdl(take("KEY") || take("INDEX"));
    return (unique ? "UNIQUE " : "") + "INDEX " + identifier() + " " + indexFields();
  }
  const isIndex = () => ["KEY", "INDEX", "UNIQUE"].includes(tokens[offset]?.toUpperCase());
  function column() {
    const id = identifier();
    const type = tokens[offset++]?.toUpperCase();
    requireDdl(
      /^(TINYINT|SMALLINT|MEDIUMINT|INT|INTEGER|BIGINT|ENUM|SET|BIT|DECIMAL|FLOAT|DOUBLE|CHAR|VARCHAR|BINARY|VARBINARY|(?:TINY|MEDIUM|LONG)?(?:TEXT|BLOB)|JSON|DATE|DATETIME|TIME|TIMESTAMP)$/.test(
        type,
      ),
    );
    let sql = id + " " + type;
    if (type === "ENUM" || type === "SET") sql += list(member);
    else if (tokens[offset] === "(") sql += list(number);
    if (take("UNSIGNED")) sql += " UNSIGNED";
    if (take("NOT")) {
      expect("NULL");
      sql += " NOT NULL";
    } else if (take("NULL")) sql += " NULL";
    if (take("DEFAULT"))
      sql += " DEFAULT " + (take("NULL") ? "NULL" : number());
    if (take("PRIMARY")) {
      expect("KEY");
      sql += " PRIMARY KEY";
    }
    return sql;
  }
  function foreignKey() {
    const prefix = take("CONSTRAINT") ? "CONSTRAINT " + identifier() + " " : "";
    expect("FOREIGN");
    expect("KEY");
    const fields = list(identifier);
    expect("REFERENCES");
    const parent = table();
    let sql = prefix + "FOREIGN KEY " + fields + " REFERENCES " + parent + " " + list(identifier);
    const actions = new Set();
    while (take("ON")) {
      const event = tokens[offset++]?.toUpperCase();
      requireDdl((event === "DELETE" || event === "UPDATE") && !actions.has(event));
      actions.add(event);
      sql += " ON " + event;
      if (take("CASCADE")) sql += " CASCADE";
      else if (take("RESTRICT")) sql += " RESTRICT";
      else if (take("SET")) {
        expect("NULL");
        sql += " SET NULL";
      } else {
        expect("NO");
        expect("ACTION");
        sql += " NO ACTION";
      }
    }
    return sql;
  }
  const isForeign = () => ["FOREIGN", "CONSTRAINT"].includes(tokens[offset]?.toUpperCase());
  let sql;
  if (take("CREATE")) {
    if (take("DATABASE") || take("SCHEMA")) {
      requireDdl(name() === schema);
      sql = "CREATE DATABASE `" + schema + "`";
    } else if (take("TABLE")) {
      sql =
        "CREATE TABLE " +
        table() +
        " " +
        list(() => {
          if (isForeign()) return foreignKey();
          if (isIndex()) return index();
          if (!take("PRIMARY")) return column();
          expect("KEY");
          return "PRIMARY KEY " + list(identifier);
        });
      if (take("ENGINE")) {
        take("=");
        expect("INNODB");
      }
    } else {
      const unique = take("UNIQUE");
      expect("INDEX");
      const index = identifier();
      expect("ON");
      sql =
        "CREATE " +
        (unique ? "UNIQUE " : "") +
        "INDEX " +
        index +
        " ON " +
        table() +
        " " +
        indexFields();
    }
  } else {
    expect("ALTER");
    expect("TABLE");
    const target = table();
    const additions = [];
    do {
      expect("ADD");
      if (isForeign()) additions.push("ADD " + foreignKey());
      else if (isIndex()) additions.push("ADD " + index());
      else {
        take("COLUMN");
        additions.push("ADD COLUMN " + (tokens[offset] === "(" ? list(column) : column()));
      }
    } while (take(","));
    sql = "ALTER TABLE " + target + " " + additions.join(", ");
  }
  requireDdl(offset === tokens.length);
  return sql;
}
