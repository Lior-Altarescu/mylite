import { migration } from "./binlog-ddl.mjs";
import { GtidSet, taggedGtid } from "./binlog-gtid.mjs";
import { binaryJson, sameJson } from "./binlog-json.mjs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

import * as zlib from "node:zlib";
import { isDeepStrictEqual } from "node:util";

function check(ok, reason) {
  if (!ok) throw Error("Binary log import: " + reason);
}

const utf8 = new TextDecoder("utf8", { fatal: true, ignoreBOM: true });
class Reader {
  constructor(bytes) {
    this.bytes = bytes;
  }
  take(n) {
    check(n <= this.bytes.length, "truncated event");
    const part = this.bytes.subarray(0, n);
    this.bytes = this.bytes.subarray(n);
    return part;
  }
  uint(n) {
    return this.take(n).readUIntLE(0, n);
  }
  count() {
    const n = this.uint(1);
    check(n < 254 && n !== 251, "invalid length");
    return n < 251 ? n : this.uint(n - 250);
  }
  name() {
    const s = utf8.decode(this.take(this.uint(1)));
    check(this.uint(1) === 0, "unterminated name");
    return s;
  }
}

function quote(name) {
  check(/^[a-zA-Z0-9_$]{1,64}$/.test(name), "unsupported identifier");
  return "`" + name + "`";
}
function bit(bytes, i) {
  return bytes[i >> 3] & (1 << (i % 8));
}
const integers = new Map([
  [1, ["tinyint", 1]],
  [2, ["smallint", 2]],
  [3, ["int", 4]],
  [9, ["mediumint", 3]],
  [8, ["bigint", 8]],
]);

const pad = (value, digits = 2) => String(value).padStart(digits, "0");

function decimalReader(col, meta) {
  const precision = meta.uint(1),
    scale = meta.uint(1);
  check(
    precision >= 1 &&
      precision <= 65 &&
      scale <= Math.min(precision, 30) &&
      (col.COLUMN_TYPE === `decimal(${precision},${scale})` ||
        (scale === 0 &&
          (col.COLUMN_TYPE === `decimal(${precision})` ||
            (precision === 10 &&
              ["decimal", "decimal(0)"].includes(col.COLUMN_TYPE))))),
    "decimal precision mismatch",
  );
  // Nine digits per big-endian word, with partial groups at the outer edges.
  const whole = precision - scale;
  return (row) => {
    const negative = !(row.bytes[0] & 128);
    let digits = "";
    for (let left = precision; left > 0;) {
      const n =
        digits.length === 0 && whole % 9 ? whole % 9 : Math.min(left, 9);
      const width = [0, 1, 1, 2, 2, 3, 3, 4, 4, 4][n];
      let word = row.take(width).readUIntBE(0, width);
      if (negative) word = 2 ** (8 * width) - 1 - word;
      if (!digits.length) word = (word ^ (1 << (8 * width - 1))) >>> 0;
      check(word < 10 ** n, "invalid decimal group");
      digits += pad(word, n);
      left -= n;
    }
    const integer = digits.slice(0, whole).replace(/^0+/, "") || "0";
    return (
      (negative ? "-" : "") + integer + (scale ? "." + digits.slice(whole) : "")
    );
  };
}

const temporalTypes = new Map([
  [10, "date"],
  [17, "timestamp"],
  [18, "datetime"],
  [19, "time"],
]);

function temporalReader(type, col, meta) {
  const precision = type === 10 ? 0 : meta.uint(1);
  const name = temporalTypes.get(type);
  check(
    precision <= 6 &&
      col.DATA_TYPE === name &&
      (col.COLUMN_TYPE === `${name}(${precision})` ||
        (!precision && col.COLUMN_TYPE === name)),
    "temporal precision mismatch",
  );
  const width = Math.ceil(precision / 2);
  function fraction(raw) {
    if (!precision) return "";
    check(
      raw < 10 ** (width * 2) && (!(precision % 2) || raw % 10 === 0),
      "invalid fractional seconds",
    );
    return "." + pad(raw, width * 2).slice(0, precision);
  }
  function date(ymd, base) {
    const months = ymd >> 5;
    const year = Math.floor(months / base),
      month = months % base,
      day = ymd & 31;
    check(
      year >= 1000 && year <= 9999 && month >= 1 && month <= 12 && day >= 1,
      "unsupported date",
    );
    return `${pad(year, 4)}-${pad(month)}-${pad(day)}`;
  }
  function time(hms) {
    const hours = hms >> 12,
      minutes = (hms >> 6) & 63,
      seconds = hms & 63;
    check(
      hours <= (type === 19 ? 838 : 23) && minutes < 60 && seconds < 60,
      "invalid time",
    );
    return `${pad(hours)}:${pad(minutes)}:${pad(seconds)}`;
  }
  return (row) => {
    if (type === 10) return date(row.uint(3), 16);
    if (type === 19) {
      // Decode the biased TIME2 integer and fraction together to preserve
      // negative values smaller than one second.
      const unit = 256 ** width;
      const value =
        row.take(3 + width).readUIntBE(0, 3 + width) - 0x800000 * unit;
      return (
        (value < 0 ? "-" : "") +
        time(Math.floor(Math.abs(value) / unit)) +
        fraction(Math.abs(value) % unit)
      );
    }
    const raw =
      type === 17
        ? row.take(4).readUInt32BE()
        : row.take(5).readUIntBE(0, 5) - 2 ** 39;
    const suffix = width ? fraction(row.take(width).readUIntBE(0, width)) : "";
    if (type === 17) {
      check(raw > 0, "zero timestamp unsupported");
      return (
        new Date(raw * 1000).toISOString().slice(0, 19).replace("T", " ") +
        suffix
      );
    }
    return (
      date(Math.floor(raw / 2 ** 17), 13) + " " + time(raw & 0x1ffff) + suffix
    );
  };
}

function stringReader(type, col, meta) {
  let lengthBytes;
  const width = Number(col.CHARACTER_OCTET_LENGTH);
  if (type === 252) {
    lengthBytes = meta.uint(1);
    check(
      /^(tiny|medium|long)?(text|blob)$/.test(col.DATA_TYPE) &&
        lengthBytes >= 1 &&
        lengthBytes <= 4 &&
        width === 256 ** lengthBytes - 1,
      "blob width mismatch",
    );
  } else {
    let max;
    if (type === 254) {
      // The STRING metadata splits the high bits of the width across the type byte.
      const high = meta.uint(1);
      check(
        (high | 0x30) === 254 && ["char", "binary"].includes(col.DATA_TYPE),
        "unsupported STRING type",
      );
      max = ((high ^ 254) << 4) + meta.uint(1);
    } else {
      check(
        ["varchar", "varbinary"].includes(col.DATA_TYPE),
        "unexpected VARCHAR type",
      );
      max = meta.uint(2);
    }
    check(max === width, "string width mismatch");
    lengthBytes = max > 255 ? 2 : 1;
  }
  return (row) => {
    const len = row.uint(lengthBytes);
    check(len <= width, "invalid string length");
    const bytes = row.take(len);
    // MySQL may strip trailing zero padding from a fixed BINARY image.
    if (col.DATA_TYPE === "binary" && len < width) {
      const padded = Buffer.alloc(width);
      bytes.copy(padded);
      return padded;
    }
    if (col.DATA_TYPE.endsWith("blob") || col.DATA_TYPE.endsWith("binary"))
      return bytes;
    const text = utf8.decode(bytes);
    return col.DATA_TYPE === "char" ? text.replace(/ +$/, "") : text;
  };
}

// STRING stores ENUM as a one-based ordinal and SET as a little-endian
// bitmask. The target fixture must declare the same members in source order.
function choiceReader(col, meta) {
  const isSet = col.DATA_TYPE === "set";
  const type = col.COLUMN_TYPE;
  const prefix = col.DATA_TYPE + "(";
  check(type.startsWith(prefix) && type.endsWith(")"), "invalid choice type");
  const members = [];
  const token = /\s*'((?:''|[^'\\])*)'\s*([,)])/y;
  token.lastIndex = prefix.length;
  for (;;) {
    const match = token.exec(type);
    check(match, "invalid choice member");
    members.push(match[1].replaceAll("''", "'"));
    if (match[2] === ")") break;
  }
  check(token.lastIndex === type.length && members.length <= (isSet ? 64 : 65535),
    "invalid choice declaration");
  const width = isSet ? (members.length > 40 ? 8 : Math.ceil(members.length / 8))
    : (members.length > 255 ? 2 : 1);
  check(meta.uint(1) === (isSet ? 248 : 247) && meta.uint(1) === width,
    "choice metadata mismatch");
  if (!isSet) return (row) => {
    const ordinal = row.uint(width);
    check(ordinal > 0 && ordinal <= members.length, "invalid ENUM ordinal");
    return members[ordinal - 1];
  };
  return (row) => {
    const mask = width === 8 ? row.take(8).readBigUInt64LE() : BigInt(row.uint(width));
    check(mask >> BigInt(members.length) === 0n, "invalid SET mask");
    return members.filter((_, i) => mask & (1n << BigInt(i))).join(",");
  };
}

async function tableMap(c, r) {
  const id = r.uint(6);
  r.take(2);
  const db = r.name(),
    table = r.name();
  const target = quote(db) + "." + quote(table);
  const n = r.count();
  check(n > 0 && n <= 4096, "invalid column count");
  const types = r.take(n);
  const meta = new Reader(r.take(r.count()));
  r.take(Math.ceil(n / 8));
  // Optional table metadata is a sequence of type-length-value records.
  // SIGNEDNESS uses MSB-first bits over numeric columns only.
  let signedness,
    numeric = 0;
  while (r.bytes.length) {
    const tag = r.uint(1);
    const value = r.take(r.count());
    if (tag === 1) signedness = value;
  }
  const [cols] = await c.query(
    {
      rowsAsArray: false,
      sql: "SELECT COLUMN_NAME, COLUMN_KEY, DATA_TYPE, COLUMN_TYPE, CHARACTER_OCTET_LENGTH, EXTRA FROM information_schema.COLUMNS WHERE TABLE_SCHEMA=? AND TABLE_NAME=? ORDER BY ORDINAL_POSITION",
    },
    [db, table],
  );
  check(cols.length === n, "target schema mismatch");
  const [triggers] = await c.query(
    "SELECT TRIGGER_NAME FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA=? AND EVENT_OBJECT_TABLE=?",
    [db, table],
  );
  check(!triggers.length, "target has triggers");
  const keys = [];
  const names = cols.map((col, i) => {
    if (col.COLUMN_KEY === "PRI") keys.push(i);
    check(!col.EXTRA, "unsupported target column attributes");
    return quote(col.COLUMN_NAME);
  });
  check(keys.length, "target requires primary key");
  const decode = cols.map((col, i) => {
    const type = types[i];
    if (type === 254 && ["enum", "set"].includes(col.DATA_TYPE))
      return choiceReader(col, meta);
    if (type === 16) {
      const remainder = meta.uint(1);
      const bits = meta.uint(1) * 8 + remainder;
      check(
        remainder < 8 &&
          bits >= 1 &&
          bits <= 64 &&
          (col.COLUMN_TYPE === `bit(${bits})` ||
            (bits === 1 && col.COLUMN_TYPE === "bit")),
        "BIT width mismatch",
      );
      return (row) => {
        const bytes = row.take(Math.ceil(bits / 8));
        const number = BigInt("0x" + bytes.toString("hex"));
        check(
          number < 1n << BigInt(bits) &&
            number <= BigInt(Number.MAX_SAFE_INTEGER),
          "unsupported BIT value",
        );
        return Number(number);
      };
    }
    if (type === 245) {
      check(
        col.DATA_TYPE === "json" && meta.uint(1) === 4,
        "JSON metadata mismatch",
      );
      return (row) => binaryJson(row.take(row.uint(4)));
    }
    if ([15, 254, 252].includes(type)) return stringReader(type, col, meta);
    if (temporalTypes.has(type)) return temporalReader(type, col, meta);
    const int = integers.get(type);
    check(
      (int && col.DATA_TYPE === int[0]) ||
        (type === 246 && col.DATA_TYPE === "decimal") ||
        (type === 4 && col.DATA_TYPE === "float") ||
        (type === 5 && col.DATA_TYPE === "double"),
      "unsupported or mismatched column type",
    );
    const unsigned = col.COLUMN_TYPE.includes("unsigned");
    if (signedness) {
      const mask = 0x80 >> (numeric % 8);
      check(
        Boolean(signedness[numeric >> 3] & mask) === unsigned,
        "integer signedness mismatch",
      );
    }
    numeric++;
    if (type === 246) return decimalReader(col, meta);
    if (type === 4 || type === 5) {
      check(
        meta.uint(1) === (type === 4 ? 4 : 8),
        "invalid floating-point width",
      );
      return (row) => {
        const value =
          type === 4 ? row.take(4).readFloatLE() : row.take(8).readDoubleLE();
        check(Number.isFinite(value), "invalid floating-point value");
        return value;
      };
    }
    return (row) => {
      const bytes = row.take(int[1]);
      if (int[1] === 8)
        return String(
          unsigned ? bytes.readBigUInt64LE() : bytes.readBigInt64LE(),
        );
      return unsigned
        ? bytes.readUIntLE(0, int[1])
        : bytes.readIntLE(0, int[1]);
    };
  });
  check(
    !signedness || signedness.length === Math.ceil(numeric / 8),
    "invalid signedness bitmap",
  );
  check(!meta.bytes.length, "unexpected column metadata");
  const where = keys.map((i) => names[i] + "=?").join(" AND ");
  const list = names.join(",");
  return {
    id,
    n,
    read(row) {
      const nulls = row.take(Math.ceil(n / 8));
      return decode.map((fn, i) => (bit(nulls, i) ? null : fn(row)));
    },
    async apply(before, after) {
      if (!before) {
        await c.execute(
          `INSERT INTO ${target} (${list}) VALUES (${names.map(() => "?")})`,
          after,
        );
        return;
      }
      const args = keys.map((i) => before[i]);
      const [rows] = await c.execute(
        `SELECT ${list} FROM ${target} WHERE ${where} FOR UPDATE`,
        args,
      );
      check(rows.length === 1, "before image mismatch: missing target row");
      const mismatch = before.findIndex((value, i) => {
        const stored = rows[0][i];
        if (types[i] === 245) return !sameJson(value, stored);
        if (types[i] === 16 && value !== null && Buffer.isBuffer(stored))
          return BigInt(value) !== BigInt("0x" + stored.toString("hex"));
        return !isDeepStrictEqual(value, stored);
      });
      check(mismatch < 0, "before image mismatch at column " + names[mismatch]);
      if (after) {
        await c.execute(
          `UPDATE ${target} SET ${names.map((name) => name + "=?")} WHERE ${where}`,
          [...after, ...args],
        );
      } else await c.execute(`DELETE FROM ${target} WHERE ${where}`, args);
    },
  };
}

// Caller supplies a trusted closed file and matching fixtures. Never run Query event SQL.
export async function applyBinlog(server, bytes) {
  check(typeof zlib.crc32 === "function", "Node with zlib.crc32 required");
  check(
    bytes instanceof Uint8Array && bytes.length <= 64 * 1024 * 1024,
    "expected at most 64 MiB",
  );
  const file = Buffer.from(bytes);
  check(file.subarray(0, 4).toString("hex") === "fe62696e", "bad magic");
  return applyEvents(server, fileEvents(file));
}

function verify(event) {
  check(
    event.length >= 23 && event.readUInt32LE(9) === event.length,
    "invalid event size",
  );
  check(
    zlib.crc32(event.subarray(0, -4)) === event.readUInt32LE(event.length - 4),
    "checksum mismatch",
  );
}

function* fileEvents(file) {
  for (let pos = 4; pos < file.length;) {
    check(file.length - pos >= 23, "truncated header");
    const size = file.readUInt32LE(pos + 9);
    const event = file.subarray(pos, pos + size);
    verify(event);
    pos += size;
    check(event.readUInt32LE(13) === pos, "invalid position");
    yield event;
  }
}

async function applyEvents(server, events, executed, ddlSchema, checkpoint) {
  let pending;
  const c = await server.connect({
    rowsAsArray: true,
    supportBigNumbers: true,
    bigNumberStrings: true,
    dateStrings: true,
    jsonStrings: true,
  });
  // The importer owns this connection. A source flag applies only to the
  // corresponding event and never changes global settings on the target.
  let appliedChecks;
  const applyChecks = async (bits) => {
    if (bits === appliedChecks) return;
    const foreign = bits & 2 ? 0 : 1;
    const unique = bits & 4 ? 0 : 1;
    await c.query(`SET SESSION foreign_key_checks=${foreign}, unique_checks=${unique}`);
    appliedChecks = bits;
  };
  const finish = async (sql) => {
    if (checkpoint) {
      await server.owner.control(server.index, "armCheckpoint", {
        connection: c.threadId,
        channel: checkpoint.channel,
        previous: checkpoint.previous,
        origin:
          checkpoint.preserveGtid && pending
            ? {
                tag: pending.tag,
                sid: pending.header.toString("hex", 1, 17),
                seq: String(pending.header.readBigUInt64LE(17)),
              }
            : undefined,
        next: checkpoint.cursor(),
        sql,
      });
    }
    await c.query(sql);
  };
  const maps = new Map();
  let state = "format",
    transactions = 0,
    changes = 0;
  try {
    await c.query("SET time_zone='+00:00'");
    await c.beginTransaction();
    for (const event of events) {
      const r = new Reader(event.subarray(19, -4));
      const type = event[4];
      if (state === "format" || state === "rotate") {
        check(
          type === 15 &&
            r.uint(2) === 4 &&
            r.bytes[54] === 19 &&
            r.bytes.at(-1) === 1,
          "expected v4 CRC32 format",
        );
        state = "idle";
      } else if (state === "idle" && type === 35) {
        continue;
      } else if (state === "idle" && (type === 4 || type === 3)) {
        state = type === 4 ? "rotate" : "stop";
      } else if (
        state === "idle" &&
        (type === 33 || type === 34 || type === 42)
      ) {
        check(!executed || type !== 34, "anonymous transaction in GTID stream");
        check(
          !checkpoint?.preserveGtid || type !== 34,
          "GTID preservation requires a source transaction ID",
        );
        pending = type === 42 ? taggedGtid(r.bytes) : { header: r.take(25) };
        state = "begin";
      } else if ((state === "begin" || state === "rows") && type === 2) {
        r.take(8);
        const dbLen = r.uint(1);
        check(r.uint(2) === 0, "source statement failed");
        const status = r.take(r.uint(2));
        // Q_FLAGS2_CODE, when present, is first in MySQL Query events.
        check(status[0] !== 0 || status.length >= 5, "truncated query flags");
        const database = utf8.decode(r.take(dbLen));
        check(r.uint(1) === 0, "invalid query schema");
        const statement = utf8.decode(r.bytes);
        if (state === "rows") {
          // MySQL prunes rolled-back row events but can leave the marker.
          // Never run SQL or accept a new transaction boundary here.
          check(!maps.size && /^SAVEPOINT `[A-Za-z0-9_$]{1,64}`$/.test(statement),
            "unexpected statement inside row transaction");
          continue;
        }
        if (statement !== "BEGIN") {
          check(ddlSchema !== undefined, "only row transactions supported");
          const sql = migration(statement, database, ddlSchema);
          await applyChecks(status[0] === 0 ? (status.readUInt32LE(1) >>> 25) & 6 : 0);
          executed?.record(pending);
          // DDL implicitly commits. In this mode no earlier transaction
          // shares the batch and the caller gets this exact resume point.
          await finish(sql);
          return { transactions: 1, changes: 0 };
        }
        state = "rows";
      } else if (state === "rows" && type === 19) {
        const map = await tableMap(c, r);
        maps.set(map.id, map);
      } else if (state === "rows" && [30, 31, 32].includes(type)) {
        const map = maps.get(r.uint(6));
        const flags = r.uint(2);
        check(
          map && r.uint(2) === 2 && r.count() === map.n,
          "invalid row header",
        );
        for (let j = 0; j < (type === 31 ? 2 : 1); j++) {
          const mask = r.take(Math.ceil(map.n / 8));
          for (let i = 0; i < map.n; i++)
            check(bit(mask, i), "FULL row images required");
        }
        await applyChecks(flags & 6);
        do {
          await map.apply(
            type === 30 ? null : map.read(r),
            type === 32 ? null : map.read(r),
          );
          changes++;
        } while (r.bytes.length);
        if (flags & 1) maps.clear();
      } else if (state === "rows" && type === 16 && r.bytes.length === 8) {
        maps.clear();
        executed?.record(pending);
        transactions++;
        state = "idle";
        if (ddlSchema !== undefined || checkpoint?.preserveGtid) break;
      } else
        throw Error(`Binary log import: unexpected event ${type} in ${state}`);
    }
    check(
      ["idle", "rotate", "stop"].includes(state),
      "incomplete file or transaction",
    );
    await finish("COMMIT");
    return { transactions, changes };
  } catch (error) {
    await c.rollback().catch(() => {});
    throw error;
  } finally {
    await c.end();
  }
}

// mysql2's public event stream discards raw row images. Keep its authentication,
// packet assembly and command handling, but retain the CRC-protected payloads.
function fileRequest(cursor) {
  const request = Buffer.alloc(15 + cursor.file.length);
  request[4] = 0x12; // COM_BINLOG_DUMP
  request.writeUInt32LE(cursor.position, 5);
  request[9] = 1; // BINLOG_DUMP_NON_BLOCK, server id 0
  request.write(cursor.file, 15, "ascii");
  return request;
}

function download(source, request) {
  const require = createRequire(import.meta.url);
  const lib = join(dirname(require.resolve("mysql2")), "lib");
  const Command = require(join(lib, "commands/command.js"));
  const Packet = require(join(lib, "packets/packet.js"));
  const events = [];
  let size = 0;
  return new Promise((resolve, reject) => {
    class RawDump extends Command {
      start(packet, connection) {
        connection.writePacket(new Packet(0, request, 0, request.length));
        return this.receive;
      }
      receive(packet) {
        if (packet.isEOF()) {
          resolve(events);
          return null;
        }
        const payload = packet.buffer.subarray(packet.offset, packet.end);
        size += payload.length;
        if (
          payload.length < 20 ||
          payload[0] !== 0 ||
          size > 64 * 1024 * 1024
        ) {
          reject(Error("Invalid binary log packet or dump exceeds 64 MiB"));
          return null;
        }
        events.push(Buffer.from(payload.subarray(1)));
        return this.receive;
      }
    }
    const command = new RawDump();
    command.onResult = reject;
    command.once("error", reject);
    source.connection.addCommand(command);
  });
}

function validFile(file) {
  return typeof file === "string" && /^[a-zA-Z0-9_.-]{1,255}$/.test(file);
}

function* streamEvents(events, cursor) {
  let format = true;
  for (const event of events) {
    check(event.length >= 19, "truncated event");
    const type = event[4],
      end = event.readUInt32LE(13);
    // Artificial rotates identify the requested file. Some sources omit
    // the CRC before a replica registers, so require the exact cursor.
    if (type === 4 && end === 0 && format) {
      const length = 27 + cursor.file.length;
      if (event.length !== length) verify(event);
      check(
        (event.length === length || event.length === length + 4) &&
          event.readUInt32LE(9) === event.length &&
          event.readBigUInt64LE(19) === BigInt(cursor.position) &&
          event.subarray(27, length).equals(Buffer.from(cursor.file)),
        "unexpected source cursor",
      );
      continue;
    }
    verify(event);
    if (format && type === 15 && end === 0 && cursor.position > 4) {
      // The synthetic description on resume consumes no source bytes.
      format = false;
      yield event;
      continue;
    }
    check(end === cursor.position + event.length, "invalid stream position");
    cursor.position = end;
    format = false;
    if (type === 4) {
      const file = utf8.decode(event.subarray(27, -4));
      check(
        validFile(file) && event.readBigUInt64LE(19) === 4n,
        "invalid rotation",
      );
      cursor.file = file;
      cursor.position = 4;
      format = true;
    }
    yield event;
  }
}

// GTID auto-position can skip entire transactions and files. Only permit
// non-contiguous offsets between transactions, never within a row group.
function* gtidEvents(events) {
  let pos = 4,
    inGroup = false;
  for (const event of events) {
    const type = event[4],
      end = event.readUInt32LE(13);
    if (type === 4 && end === 0 && !inGroup) {
      check(
        event.length > 27 && event.readUInt32LE(9) === event.length,
        "invalid initial rotation",
      );
      pos = 4;
      continue;
    }
    verify(event);
    if ((type === 27 || type === 41) && !inGroup) continue;
    check(
      inGroup ? end === pos + event.length : end >= pos + event.length,
      "invalid GTID stream position",
    );
    pos = type === 4 ? 4 : end;
    if (type === 33 || type === 42) inGroup = true;
    if (type === 16) inGroup = false;
    yield event;
  }
}

const retryableSourceErrors = new Set([
  "ECONNREFUSED", "ECONNRESET", "ETIMEDOUT", "EPIPE", "EHOSTUNREACH",
  "ENETUNREACH", "EAI_AGAIN", "PROTOCOL_CONNECTION_LOST", "ER_SERVER_SHUTDOWN",
  "MYLITEDB_NODE_OFFLINE",
]);

async function pause(intervalMs, signal) {
  try {
    await delay(intervalMs, undefined, { signal });
  } catch (error) {
    if (!signal?.aborted) throw error;
  }
}

export function pullBinlog(server, source, start, options) {
  return pull(server, source, start, options);
}

async function pull(server, source, start, options, follow) {
  let cursor, events, executed, ddlSchema, checkpoint;
  try {
    ddlSchema = options?.ddlSchema;
    check(
      ddlSchema === undefined ||
        (typeof ddlSchema === "string" &&
          /^[A-Za-z0-9_$]{1,64}$/.test(ddlSchema)),
      "invalid DDL schema",
    );
    const preserveGtid = options?.preserveGtid === true;
    check(
      !preserveGtid || options?.checkpoint !== undefined,
      "GTID preservation requires a named checkpoint",
    );
    if (options?.checkpoint !== undefined) {
      const channel = options.checkpoint;
      const previous = await server.getBinlogCheckpoint(channel);
      if (previous) {
        check(
          (start.gtidSet !== undefined) === (previous.gtidSet !== undefined),
          "checkpoint mode mismatch",
        );
        check(
          !start.uuid || start.uuid === previous.uuid,
          "checkpoint UUID mismatch",
        );
        start = previous;
      }
      checkpoint = {
        preserveGtid,
        channel,
        previous,
        cursor: () =>
          executed
            ? { uuid: cursor.uuid, gtidSet: executed.toString() }
            : cursor,
      };
    }
    const { file, position = 4, uuid } = start;
    check(typeof zlib.crc32 === "function", "Node with zlib.crc32 required");
    if (start.gtidSet !== undefined) {
      check(
        file === undefined && start.position === undefined,
        "ambiguous source cursor",
      );
      executed = new GtidSet(start.gtidSet);
    } else
      check(
        validFile(file) &&
          Number.isInteger(position) &&
          position >= 4 &&
          position <= 0xffffffff,
        "invalid source cursor",
      );
    // Only source I/O can be repeated safely. Never retry a target operation
    // whose commit may already have succeeded, even on a transport error.
    let expectedUuid = uuid;
    for (let attempt = 0; ; attempt++) {
      if (follow?.signal?.aborted) return;
      try {
        if (follow) source = await follow.connect();
        if (follow?.signal?.aborted) return;
        const [[identity]] = await source.query({
          sql: "SELECT @@server_uuid AS uuid",
          rowsAsArray: false,
        });
        check(
          typeof identity.uuid === "string" && identity.uuid.length > 0 &&
            (!expectedUuid || identity.uuid === expectedUuid),
          "source UUID mismatch",
        );
        // Pin the first identity even if the first dump disconnects.
        expectedUuid = identity.uuid;
        cursor = { file, position, uuid: expectedUuid };
        await source.query("SET @source_binlog_checksum='CRC32'");
        events = await download(
          source,
          executed ? executed.request() : fileRequest(cursor),
        );
        break;
      } catch (error) {
        if (!follow || !retryableSourceErrors.has(error?.code)) throw error;
        if (follow.signal?.aborted) return;
        if (attempt >= follow.sourceRetries) throw error;
        source?.destroy();
        source = undefined;
        await pause(follow.intervalMs, follow.signal);
      }
    }
  } finally {
    source?.destroy();
  }
  if (executed) {
    const result = await applyEvents(
      server,
      gtidEvents(events),
      executed,
      ddlSchema,
      checkpoint,
    );
    return {
      ...result,
      cursor: { uuid: cursor.uuid, gtidSet: executed.toString() },
    };
  }
  const result = await applyEvents(
    server,
    streamEvents(events, cursor),
    undefined,
    ddlSchema,
    checkpoint,
  );
  return { ...result, cursor };
}

export async function* followBinlog(
  server,
  connect,
  cursor,
  { intervalMs = 250, sourceRetries = 0, signal, ddlSchema, checkpoint, preserveGtid } = {},
) {
  check(
    Number.isInteger(intervalMs) && intervalMs > 0 && intervalMs <= 2147483647,
    "invalid poll interval",
  );
  check(
    Number.isSafeInteger(sourceRetries) && sourceRetries >= 0,
    "invalid source retry count",
  );
  const follow = { connect, intervalMs, sourceRetries, signal };
  while (!signal?.aborted) {
    const result = await pull(server, undefined, cursor, {
      preserveGtid,
      ddlSchema,
      checkpoint,
    }, follow);
    if (!result) return;
    if (
      result.cursor.gtidSet !== cursor.gtidSet ||
      result.cursor.file !== cursor.file ||
      result.cursor.position !== cursor.position ||
      !cursor.uuid
    ) {
      cursor = { ...result.cursor };
      yield result;
    }
    if (signal?.aborted) return;
    if ((ddlSchema !== undefined || preserveGtid) && result.transactions)
      continue;
    await pause(intervalMs, signal);
  }
}
