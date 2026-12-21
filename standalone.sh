#!/usr/bin/env bash
# Disposable test oracles only. Run as a non-root user on Linux.
set -euo pipefail
base=$(realpath "${1:?expected directory containing per-version MySQL installations}")
kit=$(realpath "${2:?expected sql-ddl-kit checkout}")
driver=$(realpath "${3:-$kit/node_modules/mysql2/promise.js}")
[[ -f $driver ]] || { echo "Pass the path to mysql2/promise.js as argument 3" >&2; exit 1; }
cd "$(dirname "$0")"
umask 077
scratch=$(mktemp -d "${TMPDIR:-/tmp}/mylite.XXXXXXXX")
pids=()
cleanup() {
  for pid in "${pids[@]}"; do kill -TERM "$pid" 2>/dev/null || true; done
  wait || true
  rm -rf -- "$scratch"
}
trap cleanup EXIT
trap 'exit 130' INT TERM
for version in 8.4.10 9.7.4 26.7.0 26.10.0; do
  root="$base/$version"
  socket="$scratch/$version.s"
  args=(--no-defaults "--basedir=$root" "--datadir=$scratch/$version" --skip-networking
        --event-scheduler=OFF --mysqlx=OFF --skip-log-bin --secure-file-priv=NULL --innodb-buffer-pool-size=48M
        --innodb-flush-log-at-trx-commit=2)
  log="$scratch/$version.log"
  "$root/bin/mysqld" "${args[@]}" --initialize-insecure >"$log" 2>&1 || { cat "$log"; exit 1; }
  "$root/bin/mysqld" "${args[@]}" --socket="$socket" --pid-file="$scratch/$version.pid" >>"$log" 2>&1 &
  pids+=("$!")
  ready=false
  for ((i=0;i<120;i++)); do
    if "$root/bin/mysql" --no-defaults --socket="$socket" -uroot -e 'SELECT 1' >/dev/null 2>&1; then
      ready=true
      break
    fi
    sleep 0.25
  done
  if [[ $ready != true ]]; then cat "$log"; exit 1; fi
done
node native-live.mjs "$scratch" "$driver" "$kit"
node phase-live.mjs "$scratch" "$driver"
node scalar-matrix.mjs "$scratch" "$driver"
node database-live.mjs "$scratch" "$driver"
node changes-live.mjs "$scratch" "$driver"
node next-live.mjs "$scratch" "$driver"
cargo build --locked --release --manifest-path wire/Cargo.toml
node server-live.mjs "$scratch" "$driver" "${CARGO_TARGET_DIR:-wire/target}/release/mylite-wire"
node workload-live.mjs "$scratch" "$driver" "${CARGO_TARGET_DIR:-wire/target}/release/mylite-wire"
node concurrency-live.mjs "$scratch" "$driver" "${CARGO_TARGET_DIR:-wire/target}/release/mylite-wire"
timeout 120 node wire-live.mjs "$scratch" "$driver" "${CARGO_TARGET_DIR:-wire/target}/release/mylite-wire"
# Optional upstream regression and client suites. Use only on the disposable servers above.
if [[ -n ${MYLITE_MATH_TEST:-} ]]; then
  node release-live.mjs "$scratch" "$driver" "$MYLITE_MATH_TEST"
fi
if [[ -n ${MYLITE_ORM_DIR:-} ]]; then
  for version in 8.4.10 9.7.4 26.7.0 26.10.0; do
    "$base/$version/bin/mysql" --no-defaults --socket="$scratch/$version.s" -uroot -e "CREATE DATABASE IF NOT EXISTS ddl_test"
  done
  timeout 120 node integration/orm.mjs "$scratch" "$MYLITE_ORM_DIR" "${CARGO_TARGET_DIR:-wire/target}/release/mylite-wire"
fi
