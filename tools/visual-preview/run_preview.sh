#!/usr/bin/env bash
# Headless visual preview driver.
# Injects ui_preview.rs ONLY into a temporary source copy, builds with an isolated
# CARGO_TARGET_DIR (seeded from an existing local target cache, never sharing cargo's
# build lock with other workers), runs the real egui UI, and rasterizes painter meshes.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SRC_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
PARENT_ROOT="$(dirname "$SRC_ROOT")"

WORK_ROOT="${STARTRAIL_PREVIEW_WORK:-$PARENT_ROOT/.visual-preview-work}"
OUT_DIR="${STARTRAIL_PREVIEW_OUT:-/tmp/startrail-preview-out}"
SEED_TARGET="${STARTRAIL_PREVIEW_SEED_TARGET:-$SRC_ROOT/target}"
STRICT="${STARTRAIL_PREVIEW_STRICT:-1}"

mkdir -p "$WORK_ROOT" "$OUT_DIR"
exec 9>"$WORK_ROOT/.lock"
flock 9

WORK_SRC="$WORK_ROOT/src"
WORK_TARGET="$WORK_ROOT/target"
mkdir -p "$WORK_TARGET"

# Seed an isolated target cache once so dependencies stay compiled without touching
# the shared CARGO_TARGET_DIR (which another worker may hold locked).
if [[ ! -d "$WORK_TARGET/debug" && -d "$SEED_TARGET/debug" ]]; then
    echo "[preview] seeding isolated target cache from $SEED_TARGET (one-time copy)"
    cp -a "$SEED_TARGET/." "$WORK_TARGET/"
fi

# Refresh the temporary source copy from the live tree on every run.
rm -rf "$WORK_SRC"
mkdir -p "$WORK_SRC"
cp -a "$SRC_ROOT/Cargo.toml" "$SRC_ROOT/Cargo.lock" "$SRC_ROOT/.cargo" "$SRC_ROOT/crates" "$WORK_SRC/"

# Inject preview runner only in the temporary copy; original main.rs is untouched.
python3 - "$WORK_SRC/crates/app/src/main.rs" <<'PY'
import sys
from pathlib import Path
p = Path(sys.argv[1])
s = p.read_text(encoding="utf-8")
if "mod ui_preview;" in s:
    raise SystemExit("ui_preview already injected")
if "fn main()" not in s:
    raise SystemExit("could not find fn main() to wrap")
s = s.replace("fn main()", "fn native_main()", 1)
s += """
#[cfg(not(test))]
mod ui_preview;

fn main() -> eframe::Result {
    if std::env::var_os("STARTRAIL_PREVIEW_DIR").is_some() {
        ui_preview::run();
        Ok(())
    } else {
        native_main()
    }
}
"""
p.write_text(s, encoding="utf-8")
PY
cp -a "$SCRIPT_DIR/ui_preview.rs" "$WORK_SRC/crates/app/src/ui_preview.rs"

echo "[preview] building isolated copy at $WORK_SRC"
CARGO_TARGET_DIR="$WORK_TARGET" cargo build --offline --manifest-path "$WORK_SRC/Cargo.toml" -p startrail-app --bin startrail-app

BIN="$WORK_TARGET/debug/startrail-app"
echo "[preview] capturing real egui meshes -> $OUT_DIR"
STARTRAIL_PREVIEW_DIR="$OUT_DIR" "$BIN"

RASTER_ARGS=(--report "$OUT_DIR/report.json")
if [[ "$STRICT" == "1" ]]; then
    RASTER_ARGS+=(--strict)
fi
python3 "$SCRIPT_DIR/raster.py" "$OUT_DIR" "${RASTER_ARGS[@]}"
