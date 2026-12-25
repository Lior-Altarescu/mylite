// GTID text uses inclusive upper endpoints. The dump protocol uses exclusive
// endpoints. Keep intervals compressed and use BigInt throughout.
const uuid = /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/;
const tagName = /^[a-z_][a-z0-9_]{0,31}$/;
const limit = (1n << 63n) - 1n;

function valid(ok) {
  if (!ok) throw Error("Binary log import: invalid or unsupported GTID set");
}

export class GtidSet {
  #groups = new Map();

  constructor(text) {
    valid(typeof text === "string" && text.length <= 1024 * 1024);
    if (!text.trim()) return;
    for (const group of text.toLowerCase().split(",")) {
      const [sid, ...ranges] = group.trim().split(":");
      valid(uuid.test(sid) && ranges.length);
      let key = sid,
        needsRange = false;
      for (const range of ranges) {
        if (tagName.test(range)) {
          valid(!needsRange);
          key = sid + ":" + range;
          needsRange = true;
          continue;
        }
        const match = /^([1-9]\d{0,18})(?:-([1-9]\d{0,18}))?$/.exec(range);
        valid(match);
        const start = BigInt(match[1]),
          end = BigInt(match[2] ?? match[1]) + 1n;
        valid(start < end && end <= limit);
        if (!this.#groups.has(key)) this.#groups.set(key, []);
        this.#groups.get(key).push([start, end]);
        needsRange = false;
      }
      valid(!needsRange);
    }
    for (const [sid, entries] of this.#groups) {
      const merged = [];
      entries.sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
      for (const entry of entries) {
        const last = merged.at(-1);
        if (!last || last[1] < entry[0]) merged.push(entry);
        else if (entry[1] > last[1]) last[1] = entry[1];
      }
      this.#groups.set(sid, merged);
    }
  }

  record({ header, tag }) {
    const hex = header.toString("hex", 1, 17);
    const sid =
      [
        hex.slice(0, 8),
        hex.slice(8, 12),
        hex.slice(12, 16),
        hex.slice(16, 20),
        hex.slice(20),
      ].join("-") + (tag ? ":" + tag : "");
    const seq = header.readBigUInt64LE(17);
    valid(seq > 0n && seq < limit);
    const entries = this.#groups.get(sid) ?? [];
    let lo = 0,
      hi = entries.length;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      if (entries[mid][0] <= seq) lo = mid + 1;
      else hi = mid;
    }
    const prev = entries[lo - 1],
      next = entries[lo];
    if (prev && prev[1] > seq) throw Error("Binary log import: duplicate GTID");
    if (prev && prev[1] === seq) {
      prev[1]++;
      if (next && next[0] === prev[1]) {
        prev[1] = next[1];
        entries.splice(lo, 1);
      }
    } else if (next && next[0] === seq + 1n) next[0] = seq;
    else entries.splice(lo, 0, [seq, seq + 1n]);
    this.#groups.set(sid, entries);
  }

  toString() {
    const groups = new Map();
    for (const key of [...this.#groups.keys()].sort()) {
      const [sid, tag] = key.split(":");
      if (!groups.has(sid)) groups.set(sid, [sid]);
      const parts = groups.get(sid);
      if (tag) parts.push(tag);
      for (const [a, b] of this.#groups.get(key))
        parts.push(b === a + 1n ? String(a) : `${a}-${b - 1n}`);
    }
    return [...groups.values()].map((parts) => parts.join(":")).join(",");
  }

  request() {
    const tagged = [...this.#groups.keys()].some((key) => key.includes(":"));
    let size = 8;
    for (const [key, entries] of this.#groups)
      size +=
        24 + entries.length * 16 + (tagged ? 1 + key.slice(37).length : 0);
    const packet = Buffer.alloc(27 + size);
    packet[4] = 0x1e; // COM_BINLOG_DUMP_GTID
    packet[5] = 3; // NON_BLOCK | THROUGH_GTID, server ID 0 and empty filename
    packet.writeBigUInt64LE(4n, 15);
    packet.writeUInt32LE(size, 23);
    // Format 1 marks both ends of the count word and adds a tag length
    // even for untagged UUIDs in a mixed set.
    const count = BigInt(this.#groups.size);
    let pos = packet.writeBigUInt64LE(
      tagged ? (1n << 56n) | (count << 8n) | 1n : count,
      27,
    );
    for (const [key, entries] of this.#groups) {
      const [sid, tag = ""] = key.split(":");
      pos += packet.write(sid.replaceAll("-", ""), pos, "hex");
      if (tagged) {
        packet[pos++] = tag.length * 2;
        pos += packet.write(tag, pos, "ascii");
      }
      pos = packet.writeBigUInt64LE(BigInt(entries.length), pos);
      for (const [a, b] of entries) {
        pos = packet.writeBigUInt64LE(a, pos);
        pos = packet.writeBigUInt64LE(b, pos);
      }
    }
    return packet;
  }
}

// GTID_TAGGED_LOG_EVENT uses MySQL's versioned serialization. Trailing
// ones in the first byte count continuation bytes. Signed fields use zigzag.
export function taggedGtid(bytes) {
  let pos = 0;
  function number() {
    valid(pos < bytes.length);
    const first = bytes[pos++];
    let extra = 0;
    while (extra < 8 && first & (1 << extra)) extra++;
    valid(pos + extra <= bytes.length);
    let result = 0n;
    for (let i = extra - 1; i >= 0; i--)
      result = (result << 8n) | BigInt(bytes[pos + i]);
    pos += extra;
    return extra === 8
      ? result
      : (result << BigInt(7 - extra)) | BigInt(first >> (extra + 1));
  }
  valid(
    number() === 1n && number() === BigInt(bytes.length) && number() === 0n,
  );
  const header = Buffer.alloc(25);
  function byte() {
    const n = number();
    valid(n < 256n);
    return Number(n);
  }
  valid(number() === 0n);
  header[0] = byte();
  valid(number() === 1n);
  for (let i = 1; i <= 16; i++) header[i] = byte();
  valid(number() === 2n);
  const encoded = number();
  valid(!(encoded & 1n) && encoded > 0n && encoded >> 1n < limit);
  header.writeBigUInt64LE(encoded >> 1n, 17);
  valid(number() === 3n);
  const length = byte();
  valid(pos + length <= bytes.length);
  const tag = bytes.toString("latin1", pos, pos + length);
  valid(tagName.test(tag));
  return { header, tag };
}
