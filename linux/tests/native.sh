#!/usr/bin/env bash
# Tests of the native engine's start (linux/native.sh) with a Proton and Windows programs
# that only pretend: no Steam, Proton, game or GPU needed.
#
# Run: linux/tests/native.sh   (exit status 0 when every case passes)
set -euo pipefail

TESTS_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
# shellcheck source=/dev/null
source "$TESTS_DIR/../common.sh"
# shellcheck source=/dev/null
source "$TESTS_DIR/../native.sh"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
failures=0
passes=0
check() {
  if [[ "$2" == "$3" ]]; then
    passes=$((passes + 1))
  else
    failures=$((failures + 1))
    printf 'FAIL %s\n  expected: %s\n  got:      %s\n' "$1" "$3" "$2" >&2
  fi
}

# `umu-run cmd /c <batch>`: does what the four lines of the batch file say.
mkdir -p "$TMP/tools"
cat >"$TMP/tools/umu-run" <<'EOF'
#!/usr/bin/env bash
unix() { local p="${1#Z:}"; printf '%s' "${p//\\//}"; }
mapfile -t lines < <(tr -d '\r' <"$(unix "$3")")
cd "$(unix "$(sed -n 's/^cd \/d "\(.*\)"$/\1/p' <<<"${lines[1]}")")" || exit 1
command="${lines[2]% > *}"
out="$(sed -n 's/.* > "\([^"]*\)" 2>&1$/\1/p' <<<"${lines[2]}")"
code="$(sed -n 's/^> "\([^"]*\)" echo %ERRORLEVEL%$/\1/p' <<<"${lines[3]}")"
eval "args=(${command//\\/\\\\})"
rc=0
"$(unix "${args[0]}")" "${args[@]:1}" >"$(unix "$out")" 2>&1 || rc=$?
echo "$rc" >"$(unix "$code")"
EOF

fresh() {
  rm -rf "$TMP/run"
  FOLDER="$TMP/run/the package/bin/native"
  GAME="$TMP/run/my game/game_scarlett_master.exe"
  PROTON="$TMP/run/GE-Proton11-17"
  export CLANCY_LINUX_DATA="$TMP/run/data" CLANCY_LINUX_CACHE="$TMP/run/cache" CLANCY_DRM_SYSFS="$TMP/run/drm" CALLS="$TMP/run/calls"
  mkdir -p "$FOLDER" "${GAME%/*}" "$PROTON" "$CLANCY_LINUX_DATA" "$CLANCY_LINUX_CACHE" "$CLANCY_DRM_SYSFS/card0/device"
  echo 0x1002 >"$CLANCY_DRM_SYSFS/card0/device/vendor"
  echo 0x73ff >"$CLANCY_DRM_SYSFS/card0/device/device"
  echo 1.2.3 >"$FOLDER/version.txt"
  echo game >"$GAME"
  : >"$CALLS"
  echo x >"$FOLDER/clancy_native.dll"
  echo x >"$FOLDER/render.pipelines"
  cat >"$FOLDER/clancy-native.exe" <<'EOF'
#!/usr/bin/env bash
printf '%s\n' "$1 ${*: -1}" >>"$CALLS"
if [[ "$1" == setup ]]; then
  if [[ -n "${REFUSES:-}" ]]; then printf 'card: x\r\nrefused\tcard\tCard 1 lacks mesh shaders\r\n'; exit 3; fi
  touch render.pack
  printf '%s' "$4" >ready.txt
  printf '#!/usr/bin/env bash\necho "game $CLANCY_CONSOLE $CLANCY_HOME $CLANCY_GAME_DIR $CLANCY_DISPLAY_SIZE ${CLANCY_SHADER_REPLACE:-none}" >>"$CALLS"\nexit "${GAME_ENDS:-0}"\n' >clancy-game.exe
  chmod +x clancy-game.exe
else
  exit "${COMPILE_ENDS:-0}"
fi
EOF
  chmod +x "$FOLDER/clancy-native.exe"
}
chmod +x "$TMP/tools/umu-run"
export PATH="$TMP/tools:$PATH"
NO_TAIL=1
play() {
  (
    export CLANCY_SHADER_REPLACE='Z:\x'
    clancy_native_play "$FOLDER" "$GAME" "$PROTON" "${1:-series-x}" "${2:-1}"
  ) >"$TMP/said" 2>&1
}
game_line() {
  printf 'game %s %s %s host none' "$1" "$(clancy_to_wine_path "$CLANCY_LINUX_DATA")" "$(clancy_to_wine_path "${GAME%/*}")"
}

fresh
play && rc=0 || rc=$?
check 'the first start ends well' "$rc" 0
check 'the first start does all three steps' "$(<"$CALLS")" "$(printf 'setup 1.2.3\ncompile alone\n%s' "$(game_line series-x)")"
check 'no batch file is left' "$(find "$CLANCY_LINUX_CACHE" -name 'clancy-native.*')" ''

: >"$CALLS"
play series-s
check 'the second start only plays' "$(<"$CALLS")" "$(game_line series-s)"

: >"$CALLS"
echo 0x7550 >"$CLANCY_DRM_SYSFS/card0/device/device"
play series-x 0
check 'another card makes both again, and --dry-run does not play' "$(<"$CALLS")" "$(printf 'setup 1.2.3\ncompile alone')"

: >"$CALLS"
echo 'GE-Proton11-18' >"$PROTON/version"
play series-x 0
check 'another Proton compiles again' "$(<"$CALLS")" 'compile alone'

: >"$CALLS"
touch "$FOLDER/render.pack.damaged"
play series-x 0
check 'a damaged pack is made again' "$(<"$CALLS")" 'setup 1.2.3'

fresh
REFUSES=1 play && rc=0 || rc=$?
check 'a refusal ends it' "$rc $(<"$CALLS")" '1 setup 1.2.3'
check 'a refusal is told in its own words' "$(grep -c 'Card 1 lacks mesh shaders' "$TMP/said")" 1

fresh
COMPILE_ENDS=3 play && rc=0 || rc=$?
check 'the game starts though not all was compiled' "$rc $(tail -n 1 "$CALLS" | cut -d ' ' -f 1)" '0 game'
check 'and that is tried again' "$([[ -e "$CLANCY_LINUX_CACHE/native/compiled.txt" ]] && echo kept || echo open)" open

fresh
GAME_ENDS=5 play && rc=0 || rc=$?
check 'a game that ends badly is told' "$rc $(grep -c 'code 5' "$TMP/said") $(grep -c -- '--engine classic' "$TMP/said")" '1 1 1'

fresh
rm "$FOLDER/render.pipelines"
play && rc=0 || rc=$?
check 'a package without the engine is told' "$rc $(grep -c 'is not in' "$TMP/said")" '1 1'

printf '[Software\\\\Wine\\\\AppDefaults\\\\clancy-game.exe] 1\n"Version"="win11"\n' >"$TMP/user.reg"
clancy_has_win11_appdefault "$TMP/user.reg" clancy-game && rc=0 || rc=$?
check 'Windows 11 is seen for the program that has it' "$rc" 0
clancy_has_win11_appdefault "$TMP/user.reg" && rc=0 || rc=$?
check 'and not for the other' "$rc" 1

printf '%d passed, %d failed\n' "$passes" "$failures"
[[ "$failures" -eq 0 ]]
