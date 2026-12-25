"""Generate the embedded transition table from a public-domain IANA tzdata installation.

Run python3 differential/export-zones.py [zoneinfo-directory] from the repo root.
Use the TZif 32-bit transition block consumed by mysql_tzinfo_to_sql.
"""
from pathlib import Path
from struct import unpack_from
import sys

root = Path(sys.argv[1] if len(sys.argv) > 1 else "/usr/share/zoneinfo")
source = (root / "tzdata.zi").read_text().splitlines()
names = set()
links = {}
for line in source:
    parts = line.split()
    if parts and parts[0] in ("Z", "Zone"):
        names.add(parts[1])
    if parts and parts[0] in ("L", "Link"):
        names.add(parts[2])
        links[parts[2]] = parts[1]


def transitions(name):
    data = (root / links.get(name, name)).read_bytes()
    assert data[:4] == b"TZif"
    count, types = unpack_from(">II", data, 32)
    times = unpack_from(f">{count}i", data, 44)
    indices = data[44 + count * 4:44 + count * 5]
    offsets = [unpack_from(">iB", data, 44 + count * 5 + i * 6) for i in range(types)]
    initial = next((v for v, dst in offsets if not dst), offsets[0][0])
    result = [(-2147483648, initial)]
    for time, index in zip(times, indices):
        seconds = offsets[index][0]
        if time == result[-1][0]:
            result[-1] = (time, seconds)
        elif seconds != result[-1][1]:
            result.append((time, seconds))
    assert all(abs(v) <= 86400 for _, v in result)
    return tuple(result)


groups = {}
for name in sorted(names):
    groups.setdefault(transitions(name), []).append(name)
with Path("src/temporal/zones.tsv").open("w") as out:
    print(source[0], file=out)
    for entries, labels in groups.items():
        print(",".join(labels), *(f"{t}:{s}" for t, s in entries), sep="\t", file=out)
print(len(names), "zone names,", len(groups), "distinct histories")
