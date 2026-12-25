#!/usr/bin/env bash
# Linux only. Each release gets a private, disposable MySQL data directory.
set -euo pipefail
umask 077
base=$(realpath "${1:?pass a directory of MySQL distributions named by release}")
shift
cd "$(dirname "$0")/.."
if (( EUID == 0 )); then echo "Run as a non-root user" >&2; exit 1; fi
driver=$(node -p 'require.resolve("mysql2/promise")')
if (( $# == 0 )); then
  mapfile -t versions < <(node --input-type=module -e 'import { releases } from "./differential/releases.mjs"; console.log(releases.join("\n"))')
  (( ${#versions[@]} )) || exit 1
  set -- "${versions[@]}"
fi
for release in "$@"; do
  export MYLITEDB_REFERENCE_RELEASE="$release"
  node --input-type=module -e 'import { selectedReleases } from "./differential/releases.mjs"; selectedReleases()'
  version=$("$base/$release/bin/mysqld" --no-defaults --version)
  [[ $version == *"Ver $release "* ]] || { echo "Expected MySQL $release, got $version" >&2; exit 1; }
done

cargo build --locked --release --manifest-path wire/Cargo.toml --target-dir target
export MYLITEDB_TEST_BINARY="$PWD/target/release/mylite-wire"
run_release() (
  export MYLITEDB_REFERENCE_RELEASE="$1"
  root="$base/$1"
  dir=$(mktemp -d "${TMPDIR:-/tmp}/mylitedb.XXXXXXXX")
  pid=
  cleanup() {
    if [[ -n $pid ]]; then
      kill -TERM "$pid" 2>/dev/null || true
      wait "$pid" || true
    fi
    rm -rf -- "$dir"
  }
  trap cleanup EXIT
  trap 'exit 130' INT TERM
  args=(--no-defaults "--basedir=$root" "--datadir=$dir/data" --skip-networking
        --event-scheduler=OFF --mysqlx=OFF --skip-log-bin --secure-file-priv=NULL
        --innodb-buffer-pool-size=48M --innodb-flush-log-at-trx-commit=2)
  echo "Starting MySQL $1"
  "$root/bin/mysqld" "${args[@]}" --initialize-insecure >"$dir/log" 2>&1 || { tail "$dir/log"; exit 1; }
  "$root/bin/mysqld" "${args[@]}" --socket="$dir/$1.s" --pid-file="$dir/server.pid" >>"$dir/log" 2>&1 &
  pid=$!
  for attempt in {1..300}; do
    if grep -q 'ready for connections' "$dir/log"; then break; fi
    kill -0 "$pid" 2>/dev/null || break
    sleep 0.1
  done
  grep -q 'ready for connections' "$dir/log" || { tail "$dir/log"; exit 1; }
  local go_probe=
  if [[ -n ${MYLITEDB_GO:-} ]]; then
    go_probe="$dir/go-driver"
    "$MYLITEDB_GO" -C differential/go-driver build -mod=readonly -o "$go_probe" .
  fi
  if [[ -n ${MYLITEDB_PYTHON:-} || -n $go_probe ]]; then
    timeout 150 node differential/drivers.mjs "$dir/$1.s" "$go_probe"
  fi
  for suite in server workload concurrency wire; do
    timeout 120 node "$suite-live.mjs" "$dir" "$driver" "$MYLITEDB_TEST_BINARY"
  done
  # MySQL starts with empty named-zone tables. Load only the comparison
  # fixtures, before the server caches any of the zone names.
  for zone in UTC America/New_York Europe/Berlin Asia/Kathmandu Australia/Lord_Howe Asia/Tokyo; do
    "$root/bin/mysql_tzinfo_to_sql" "/usr/share/zoneinfo/$zone" "$zone" |
      "$root/bin/mysql" --no-defaults --socket="$dir/$1.s" --user=root mysql
  done
  timeout 120 node differential/compare.mjs "$dir/$1.s" "$dir/data"
  timeout 120 node differential/binlog-reader.mjs "$root" "$dir/$1.s" "$dir"
  timeout 120 node differential/restart.mjs "$root" "$dir"
  timeout 120 node cluster-live.mjs "$base"
  if [[ ${MYLITEDB_GROUP_REPLICATION:-} == 1 ]]; then
    timeout 120 node cluster-live.mjs "$base" --group-replication
    timeout 180 node cluster-live.mjs "$base" --group-boot
    timeout 240 node cluster-live.mjs "$base" --group-restart
    timeout 300 node cluster-live.mjs "$base" --group-crash-rejoin
    timeout 180 node cluster-live.mjs "$base" --group-pair
    timeout 240 node cluster-live.mjs "$base" --group-blocks
    timeout 240 node cluster-live.mjs "$base" --group-seed
    timeout 240 node cluster-live.mjs "$base" --group-donor
    timeout 240 node cluster-live.mjs "$base" --group-election
    timeout 240 node cluster-live.mjs "$base" --group-tie
    timeout 300 node cluster-live.mjs "$base" --group-heal
  fi
  # A failed automatic rejoin waits five minutes before the next attempt.
  if [[ ${MYLITEDB_GROUP_RETRY:-} == 1 ]]; then
    timeout 660 node cluster-live.mjs "$base" --group-retry
  fi
)
for release in "$@"; do run_release "$release"; done
