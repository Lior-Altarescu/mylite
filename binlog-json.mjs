// MySQL binary JSON offsets start at the container's element count. Decode
// directly to JSON text so 64-bit integers never pass through a JS Number.
const utf8 = new TextDecoder("utf8", { fatal: true, ignoreBOM: true });

function requireValid(ok) {
  if (!ok) throw Error("Binary log import: invalid or unsupported binary JSON");
}

export function binaryJson(buffer) {
  requireValid(buffer.length >= 2);
  const [text, size] = value(buffer[0], buffer.subarray(1), 0);
  requireValid(size === buffer.length - 1);
  return text;
}

function value(type, bytes, depth) {
  requireValid(depth <= 100 && bytes.length > 0);
  if (type <= 3) return container(type, bytes, depth);
  if (type === 4) {
    requireValid(bytes[0] <= 2);
    return [["null", "true", "false"][bytes[0]], 1];
  }
  if (type >= 5 && type <= 8) {
    const size = type <= 6 ? 2 : 4;
    return [
      String(type % 2 ? bytes.readIntLE(0, size) : bytes.readUIntLE(0, size)),
      size,
    ];
  }
  if (type === 9 || type === 10)
    return [
      String(type === 9 ? bytes.readBigInt64LE() : bytes.readBigUInt64LE()),
      8,
    ];
  if (type === 11) {
    const number = bytes.readDoubleLE();
    requireValid(Number.isFinite(number));
    const text = Object.is(number, -0) ? "-0" : String(number);
    return [/[.e]/.test(text) ? text : text + ".0", 8];
  }
  if (type === 12) {
    let length = 0;
    for (let i = 0; i < 5 && i < bytes.length; i++) {
      length += (bytes[i] & 127) * 128 ** i;
      if (bytes[i] < 128) {
        const end = i + 1 + length;
        requireValid(end <= bytes.length);
        return [JSON.stringify(utf8.decode(bytes.subarray(i + 1, end))), end];
      }
    }
  }
  throw Error("Binary log import: unsupported JSON type or length");
}

function container(type, bytes, depth) {
  const width = type & 1 ? 4 : 2;
  const object = type < 2;
  const count = bytes.readUIntLE(0, width);
  const size = bytes.readUIntLE(width, width);
  const keyStart = 2 * width;
  const valueStart = keyStart + (object ? count * (width + 2) : 0);
  let offset = valueStart + count * (width + 1);
  requireValid(offset <= size && size <= bytes.length && count <= 1_000_000);
  const members = [];
  if (object) {
    for (let i = 0; i < count; i++) {
      const slot = keyStart + i * (width + 2);
      const length = bytes.readUInt16LE(slot + width);
      requireValid(
        bytes.readUIntLE(slot, width) === offset && offset + length <= size,
      );
      members.push({ key: bytes.subarray(offset, offset + length) });
      offset += length;
    }
  }
  for (let i = 0; i < count; i++) {
    const slot = valueStart + i * (width + 1);
    const child = bytes[slot];
    const inline = child >= 4 && child <= (width === 4 ? 8 : 6);
    // Accept packed documents only. Reject repeated/backward offsets so a
    // malformed event cannot make the decoder expand shared subtrees.
    if (!inline) requireValid(bytes.readUIntLE(slot + 1, width) === offset);
    const data = inline
      ? bytes.subarray(slot + 1, slot + 1 + width)
      : bytes.subarray(offset, size);
    const [text, length] = value(child, data, depth + 1);
    if (!inline) offset += length;
    if (object) members[i].text = text;
    else members.push(text);
  }
  requireValid(offset === size);
  if (!object) return ["[" + members.join(",") + "]", size];
  // Match the local JSON serializer's lexical key ordering for before images.
  members.sort((a, b) => Buffer.compare(a.key, b.key));
  return [
    "{" +
      members
        .map(({ key, text }, i) => {
          requireValid(!i || !key.equals(members[i - 1].key));
          return JSON.stringify(utf8.decode(key)) + ":" + text;
        })
        .join(",") +
      "}",
    size,
  ];
}

// The local serializer can use scientific notation at a different threshold.
// Only normalize floating tokens, leaving quoted strings and integers intact.
export function sameJson(a, b) {
  if (a === b) return true;
  if (a === null || b === null) return false;
  const normalize = (text) =>
    text.replace(
      /"(?:[^"\\]|\\.)*"|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/g,
      (token) =>
        token[0] !== '"' && /[.eE]/.test(token)
          ? Number(token).toExponential()
          : token,
    );
  return normalize(a) === normalize(b);
}
