#!/usr/bin/env bash
# Prepare an Android device to run SparkACEHarness, from a Linux host over adb.
#
#   scripts/device-bootstrap.sh                       # provision, skipping what is already there
#   scripts/device-bootstrap.sh --check               # report only; changes nothing
#   scripts/device-bootstrap.sh --serial 192.168.1.26:5555
#   scripts/device-bootstrap.sh --model --smoke       # also fetch the model and run one turn
#
# This is a HAL-fm operational script for our own device, not part of the upstream project: it
# provisions a phone, it does not ship in the harness. Every step is idempotent, and every check
# prints what it found, because the failure this script exists to prevent is a run that looks fine
# until the first token is needed.
#
# What it cannot do, and tells you so rather than pretending: Play Protect has to be off to install
# the Termux APK (an INSTALL_FAILED_VERIFICATION_FAILURE is that, not a bad download), and a secure
# lock screen has to be unlocked by hand once so Termux can unpack its prefix.
set -euo pipefail

TERMUX_PKG=com.termux
TERMUX_APK_URL="https://github.com/termux/termux-app/releases/download/v0.118.3/termux-app_v0.118.3%2Bgithub-debug_arm64-v8a.apk"
TERMUX_APK_SHA256=72fdb596045116bf5ba1b5bdf5b26fddb9acc0bd074ad9f2da9eb0ae85e83a4e
MODEL_URL="https://huggingface.co/bartowski/Qwen2.5-0.5B-Instruct-GGUF/resolve/main/Qwen2.5-0.5B-Instruct-Q4_K_M.gguf"
MODEL_SHA256=6eb923e7d26e9cea28811e1a8e852009b21242fb157b26149d3b188f3a8c8653
P=/data/data/com.termux/files/usr
PREFIX_PATH=$P
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

SERIAL=""
CHECK_ONLY=0
WITH_MODEL=0
WITH_SMOKE=0
while [ $# -gt 0 ]; do
  case "$1" in
    --serial) SERIAL="${2:?--serial needs a value}"; shift 2 ;;
    --check) CHECK_ONLY=1; shift ;;
    --model) WITH_MODEL=1; shift ;;
    --smoke) WITH_SMOKE=1; WITH_MODEL=1; shift ;;
    -h|--help) sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

ADB=(adb)
[ -n "$SERIAL" ] && ADB+=(-s "$SERIAL")

say()  { printf '%s\n' "$*"; }
step() { printf '\n== %s\n' "$*"; }
done_() { printf '   %s\n' "$*"; }
skip() { printf '   already: %s\n' "$*"; }
die()  { printf '\nerror: %s\n' "$*" >&2; exit 1; }

# Everything on the device runs as the Termux uid. `adb shell` joins its argv and the device
# re-parses the result, so the command must arrive as ONE quoted argument or the device's /bin/sh
# eats the quoting and reports things like an empty $PREFIX or `pkg: not found`.
drun() {
  "${ADB[@]}" shell "run-as $TERMUX_PKG env -i HOME=$P/home PREFIX=$P PATH=$P/bin:/system/bin $P/bin/bash -lc '$1'"
}

# --- 1. the host can see a device, and it is the right kind of device -----------------------------
step "host and device"
command -v adb >/dev/null || die "adb is not installed (apt install android-tools-adb)"
"${ADB[@]}" wait-for-device
STATE=$("${ADB[@]}" get-state 2>&1 | head -1)
[ "$STATE" = "device" ] || die "device state is '$STATE': authorize USB debugging on the phone (or pair it)"
ABI=$("${ADB[@]}" shell getprop ro.product.cpu.abi | tr -d '\r')
SDK=$("${ADB[@]}" shell getprop ro.build.version.sdk | tr -d '\r')
MODEL=$("${ADB[@]}" shell getprop ro.product.model | tr -d '\r')
done_ "$MODEL · $ABI · Android SDK $SDK"
[ "$ABI" = "arm64-v8a" ] || die "this harness needs arm64-v8a, device reports $ABI"
[ "$SDK" -ge 30 ] 2>/dev/null || die "Android 11 (SDK 30) or newer is needed for the wireless and run-as paths"
if [ "$SDK" -lt 34 ]; then
  say "   note: Fleet's Android support starts at Android 14 (SDK 34); this device is below that."
fi
[ "$CHECK_ONLY" = 1 ] || true

# --- 2. Termux: installed, and debuggable ---------------------------------------------------------
step "termux"
if "${ADB[@]}" shell pm list packages 2>/dev/null | tr -d '\r' | grep -qx "package:$TERMUX_PKG"; then
  skip "$TERMUX_PKG is installed"
else
  say "   installing Termux (pinned arm64 debug build, digest-checked)"
  [ "$CHECK_ONLY" = 1 ] && die "--check: Termux is missing (run without --check to install)"
  curl -sSL --max-time 300 -o "$WORK/termux.apk" "$TERMUX_APK_URL"
  ACTUAL=$(sha256sum "$WORK/termux.apk" | cut -d' ' -f1)
  [ "$ACTUAL" = "$TERMUX_APK_SHA256" ] || die "apk digest $ACTUAL != $TERMUX_APK_SHA256"
  "${ADB[@]}" install -r "$WORK/termux.apk" 2>&1 | tail -1
  "${ADB[@]}" shell pm list packages | grep -qx "package:$TERMUX_PKG" || \
    die "Termux did not install. INSTALL_FAILED_VERIFICATION_FAILURE means Play Protect: turn off Play Store > Play Protect > Scan apps with Play Protect, and tap Allow on the device prompt."
  done_ "$TERMUX_PKG installed"
fi

# `run-as` only works for a debuggable app: the GitHub debug build is, the Play and F-Droid builds are not.
if ! drun id 2>/dev/null | grep -q "uid="; then
  die "run-as $TERMUX_PKG failed. A non-debuggable build (Play/F-Droid) needs sshd + adb forward instead; install the +github-debug APK."
fi

# --- 3. the prefix exists (first foreground start builds it) --------------------------------------
step "prefix"
if drun "test -x $P/bin/bash" 2>/dev/null; then
  skip "prefix present"
else
  say "   building the Termux prefix (foreground start, so the screen must be awake and unlocked)"
  [ "$CHECK_ONLY" = 1 ] && die "--check: the Termux prefix is missing (open Termux once, then re-run)"
  "${ADB[@]}" shell input keyevent KEYCODE_WAKEUP >/dev/null 2>&1 || true
  "${ADB[@]}" shell wm dismiss-keyguard >/dev/null 2>&1 || true
  "${ADB[@]}" shell am start -n "$TERMUX_PKG/.app.TermuxActivity" >/dev/null 2>&1 || true
  for _ in $(seq 1 30); do drun "test -x $P/bin/bash" 2>/dev/null && break; sleep 2; done
  drun "test -x $P/bin/bash" 2>/dev/null || die "the prefix never appeared: unlock the phone and open Termux once, then re-run"
  done_ "prefix built"
fi

# --- 4. packages ----------------------------------------------------------------------------------
step "packages"
if [ "$CHECK_ONLY" = 1 ]; then
  for p in nodejs git python llama-cpp; do
    version=$(drun "pkg show $p 2>/dev/null | grep -m1 Version: | cut -d: -f2" | tr -d '\r ')
    printf '   %-12s %s\n' "$p" "${version:-absent}"
  done
else
  missing=""
  for p in nodejs git python llama-cpp; do
    drun "dpkg -s $p >/dev/null 2>&1" || missing="$missing $p"
  done
  if [ -z "$missing" ]; then
    skip "nodejs, git, python, llama-cpp"
  else
  # A fresh prefix is stale against its repository, and the failure is a link error, not an install
  # error: node and git die on libcrypto.so.4 until this runs. The conffile prompt fails the whole
  # upgrade when stdin is closed, so the flag is load-bearing, not decoration.
  say "   installing:$missing"
  drun "pkg upgrade -y -o Dpkg::Options::=--force-confnew >/dev/null 2>&1 || dpkg --configure -a --force-confnew >/dev/null 2>&1 || true"
  drun "pkg install -y git nodejs python llama-cpp >/dev/null 2>&1" || die "pkg install failed"
  done_ "$(drun 'node --version; python --version; command -v llama-server >/dev/null && echo llama-server-ok' | tr '\n' ' ')"
  fi
fi

# --- 5. the source, over adb (never a credential on the phone) ------------------------------------
step "source"
if [ "$CHECK_ONLY" = 1 ]; then
  if drun "test -f ~/spark/package.json"; then say "   ~/spark present"; else say "   ~/spark missing"; fi
else
  tar czf "$WORK/src.tar.gz" -C "$ROOT" --exclude=node_modules --exclude=.git --exclude=resources/bin .
  PUSHED=$(sha256sum "$WORK/src.tar.gz" | cut -d' ' -f1)
  ON_DEVICE=$(drun "cat ~/spark/.pushed-sha256 2>/dev/null" | tr -d '\r ' || true)
  if [ "$PUSHED" = "$ON_DEVICE" ]; then
    skip "the tree on the device is this tree"
  else
    "${ADB[@]}" push "$WORK/src.tar.gz" /data/local/tmp/spark-src.tar.gz >/dev/null
    drun "mkdir -p ~/spark && tar xzf /data/local/tmp/spark-src.tar.gz -C ~/spark" || die "could not unpack the source"
    printf '%s' "$PUSHED" > "$WORK/pushed.sha256"
    "${ADB[@]}" push "$WORK/pushed.sha256" /data/local/tmp/pushed.sha256 >/dev/null
    drun "cp /data/local/tmp/pushed.sha256 ~/spark/.pushed-sha256"
    done_ "$(drun 'du -sh ~/spark | cut -f1') unpacked at ~/spark (${PUSHED:0:12})"
  fi
fi

# --- 6. dependencies ------------------------------------------------------------------------------
step "dependencies"
if drun "test -d ~/spark/node_modules/@sparkaceharness 2>/dev/null || test -d ~/spark/node_modules/.pnpm" 2>/dev/null; then
  skip "node_modules present"
elif [ "$CHECK_ONLY" = 1 ]; then
  die "--check: dependencies are not installed (run without --check)"
else
  # pnpm's shebang is /usr/bin/env, which Android does not have; call it through node.
  drun "npm install -g pnpm@11.5.2 >/dev/null 2>&1 || true"
  drun "cd ~/spark && node $P/lib/node_modules/pnpm/bin/pnpm.cjs install --frozen-lockfile >/dev/null 2>&1" \
    || die "pnpm install failed (run it by hand on the device to see why)"
  done_ "dependencies installed"
fi

# --- 7. the skill environment --------------------------------------------------------------
# The engine prepares this with `uv venv --python 3.13`, and PYTHON_VERSION is hardcoded in
# packages/core/src/skills/python-env.js. uv cannot provision CPython on Android, so on the device the
# environment is seeded from Termux's own interpreter with the lock marker `ready()` checks. That is a
# workaround for a real gap: the fix is an override that lets a system interpreter stand in.
step "skill environment"
DATA_DIR=$P/tmp/sparkaceharness-run-turn/runtime/python
if drun "test -f $DATA_DIR/.sparkaceharness-lock.json && test -x $DATA_DIR/bin/python" 2>/dev/null; then
  skip "skill environment seeded"
elif [ "$CHECK_ONLY" = 1 ]; then
  die "--check: the skill environment is not seeded (run without --check)"
else
  drun "mkdir -p $DATA_DIR && (python -m venv $DATA_DIR >/dev/null 2>&1 || ln -sf $P/bin/python $DATA_DIR/bin/python)" \
    || die "could not create the skill environment"
  SHA=$(drun "sha256sum ~/spark/resources/python/requirements.lock | cut -c1-64" | tr -d '\r ')
  # The marker is written on the host and pushed: a JSON literal is three kinds of quoting going
  # through `adb shell`, and none of them survive the device's re-parse.
  printf '{"sha256": "%s"}' "$SHA" > "$WORK/lock.json"
  "${ADB[@]}" push "$WORK/lock.json" /data/local/tmp/lock.json >/dev/null
  drun "cp /data/local/tmp/lock.json $DATA_DIR/.sparkaceharness-lock.json" || die "could not write the lock marker"
  done_ "seeded against $(drun "$DATA_DIR/bin/python --version 2>&1" | tr -d '\r')"
fi

# --- 8. a model, and optionally one turn ----------------------------------------------------------
if [ "$WITH_MODEL" = 1 ]; then
  step "model"
  if drun "test -f ~/models/qwen05.gguf" 2>/dev/null; then
    skip "~/models/qwen05.gguf"
  else
    say "   fetching 380 MB (digest checked against the release before it is pushed)"
    curl -sSL --max-time 600 -o "$WORK/model.gguf" "$MODEL_URL"
    ACTUAL=$(sha256sum "$WORK/model.gguf" | cut -d' ' -f1)
    [ "$ACTUAL" = "$MODEL_SHA256" ] || die "model digest $ACTUAL != $MODEL_SHA256"
    "${ADB[@]}" push "$WORK/model.gguf" /data/local/tmp/qwen05.gguf >/dev/null
    drun "mkdir -p ~/models && cp /data/local/tmp/qwen05.gguf ~/models/ && rm -f /data/local/tmp/qwen05.gguf" \
      || die "could not place the model"
    done_ "model installed"
  fi
fi

if [ "$WITH_SMOKE" = 1 ]; then
  step "one turn"
  say "   starting llama-server at 8K context, waiting for /health, running scripts/run-turn.mjs"
  # The turn is a script pushed to the device rather than a command line: the prompt has spaces and
  # punctuation, and every one of them would have to survive `adb shell` re-parsing.
  cat > "$WORK/smoke.sh" <<'SMOKE'
nohup llama-server -m ~/models/qwen05.gguf -c 8192 --host 127.0.0.1 --port 8080 -t 4 > ~/llama.log 2>&1 &
for i in $(seq 1 90); do curl -sf http://127.0.0.1:8080/health >/dev/null 2>&1 && break; sleep 2; done
cd ~/spark && node scripts/run-turn.mjs --workspace ~/work \
  --prompt "In one sentence: what is a microharness?" \
  --endpoint http://127.0.0.1:8080/v1 --context 8192 --output 256 --json --timeout 300
kill %1 2>/dev/null || true
SMOKE
  "${ADB[@]}" push "$WORK/smoke.sh" /data/local/tmp/smoke.sh >/dev/null
  drun "bash /data/local/tmp/smoke.sh"
fi

step "done"
say "device: $MODEL ($ABI, SDK $SDK) · source: ~/spark · run: node scripts/run-turn.mjs --help"
