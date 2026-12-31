#!/usr/bin/env bash
# The native engine under Proton: the game as a Windows program of its own (bin/native).
# Sourced by linux/run.sh, which calls clancy_native_play. What the launcher does on Windows
# is done here: `clancy-native.exe setup` makes the game's program and its shaders from the
# player's own copy (once, and again after an update or with another card), `clancy-native.exe
# compile` has the driver compile them, and then the game starts.

# Whether this package or build has the engine, in folder $1.
clancy_native_shipped() {
  local name
  for name in clancy-native.exe clancy_native.dll render.pipelines; do
    [[ -f "$1/$name" ]] || return 1
  done
}

# Size and time of the files given; a dash for one that is not there.
clancy_native_files() {
  local file
  for file in "$@"; do
    stat -L -c '%s-%Y' "$file" 2>/dev/null || printf -- '-\n'
  done | paste -sd ' ' -
}

# The PCI numbers of this PC's cards.
clancy_native_cards() {
  local card
  for card in "${CLANCY_DRM_SYSFS:-/sys/class/drm}"/card*/device; do
    [[ -r "$card/vendor" && -r "$card/device" ]] || continue
    printf '%s:%s\n' "$(<"$card/vendor")" "$(<"$card/device")"
  done | sort -u | paste -sd ' ' -
}

# What the game's program and its shaders are made for: engine folder $1, game $2.
clancy_native_stamp() {
  local version=""
  [[ -r "$1/version.txt" ]] && version="$(head -n 1 "$1/version.txt" | tr -d '\r')"
  printf 'linux %s %s | %s' "$version" "$(clancy_native_files "$1/clancy_native.dll" "$1/clancy-native.exe" "$2")" "$(clancy_native_cards)"
}

# What the compiled pipelines are good for besides: Proton $1 and the graphics driver.
clancy_native_driver() {
  local version="" nvidia=""
  [[ -r "$1/version" ]] && version="$(head -n 1 "$1/version")"
  [[ -r /sys/module/nvidia/version ]] && nvidia="$(</sys/module/nvidia/version)"
  printf '%s %s %s %s' "${1##*/}" "$version" "$nvidia" \
    "$(clancy_native_files /usr/lib/libvulkan_radeon.so /usr/lib64/libvulkan_radeon.so /usr/lib/x86_64-linux-gnu/libvulkan_radeon.so)"
}

# Runs a Windows program in the engine's folder $1, its output to file $2; the rest is the
# program, by its name there, and its arguments. Gives its exit code as Windows has it in CLANCY_NATIVE_RC.
clancy_native_step() {
  local folder="$1" out="$2" batch code line arg
  shift 2
  # (By its whole path: whether `cmd` looks in the current folder is a setting.)
  line="\"$(clancy_to_wine_path "$folder/$1")\" "
  line="${line//%/%%}"
  shift
  batch="$(mktemp -p "$CLANCY_LINUX_CACHE" clancy-native.XXXXXX.cmd)"
  code="$batch.code"
  for arg in "$@"; do
    line+="\"${arg//%/%%}\" "
  done
  # (The redirection first: a digit right before `>` would be taken for a handle.)
  printf '@echo off\r\ncd /d "%s"\r\n%s> "%s" 2>&1\r\n> "%s" echo %%ERRORLEVEL%%\r\n' \
    "$(clancy_to_wine_path "$folder")" "$line" "$(clancy_to_wine_path "$out")" "$(clancy_to_wine_path "$code")" >"$batch"
  umu-run cmd /c "$(clancy_to_wine_path "$batch")" </dev/null || true
  CLANCY_NATIVE_RC="$(tr -dc '0-9-' <"$code" 2>/dev/null || true)"
  # (No code: Proton itself did not come so far.)
  CLANCY_NATIVE_RC="${CLANCY_NATIVE_RC:-1}"
  rm -f "$batch" "$code"
}

# Shows how far a step is ($1: the folder it tells it in, $2: what it does), until it is killed.
clancy_native_progress() {
  local made total key value last="" now
  while sleep 1; do
    [[ -r "$1/prepare-progress.txt" ]] || continue
    made=0 total=0
    while IFS=$'\t' read -r key value; do
      value="${value%$'\r'}"
      case "$key" in
        made) made="$value" ;;
        total) total="$value" ;;
      esac
    done <"$1/prepare-progress.txt"
    [[ "$made" =~ ^[0-9]+$ && "$total" =~ ^[0-9]+$ && "$total" -gt 0 ]] || continue
    now="$2: $made of $total ($((made * 100 / total))%)"
    [[ "$now" == "$last" ]] || printf '%s\n' "$now"
    last="$now"
    sleep 4
  done
}

# Why `setup` said no, in its own words, from its log $1.
clancy_native_refusal() {
  local why
  why="$(tr -d '\r' <"$1" 2>/dev/null | awk -F '\t' '$1 == "refused" { why = $3 } END { print why }')"
  printf '%s\n' "${why:-see $1}"
}

# Runs one of `clancy-native.exe`'s two long steps with its progress: $1 the engine's folder, $2 the
# log, $3 what it does, the rest its arguments.
clancy_native_long_step() {
  local folder="$1" log="$2" what="$3" shown
  shift 3
  rm -f "$CLANCY_LINUX_CACHE/native/prepare-progress.txt" "$CLANCY_LINUX_CACHE/native/prepare-stop"
  clancy_native_progress "$CLANCY_LINUX_CACHE/native" "$what" &
  shown=$!
  clancy_native_step "$folder" "$log" clancy-native.exe "$@"
  kill "$shown" 2>/dev/null || true
  wait "$shown" 2>/dev/null || true
}

# Makes the engine ready and starts the game in it: $1 the engine's folder, $2 the game, $3 the
# Proton, $4 the console (series-x, series-s), $5 whether to start the game (1) or only prepare (0).
# Returns 0 when the game ended well.
clancy_native_play() {
  local folder="$1" game="$2" proton="$3" console="$4" play="$5"
  local logs="$CLANCY_LINUX_DATA/logs" told="$CLANCY_LINUX_CACHE/native" stamp version="" kept tail_pid=""
  if ! clancy_native_shipped "$folder"; then
    printf 'error: the native engine is not in %s.\n' "$folder" >&2
    return 1
  fi
  if [[ ! -w "$folder" ]]; then
    printf 'error: %s cannot be written to: the native engine makes its files there.\n' "$folder" >&2
    return 1
  fi
  mkdir -p "$logs" "$told"

  stamp="$(clancy_native_stamp "$folder" "$game")"
  [[ -r "$folder/version.txt" ]] && version="$(head -n 1 "$folder/version.txt" | tr -d '\r')"
  if [[ ! -f "$folder/clancy-game.exe" || ! -f "$folder/render.pack" || -e "$folder/render.pack.damaged" ||
    "$(cat "$folder/ready.txt" 2>/dev/null || true)" != "$stamp" ]]; then
    printf 'Preparing the native engine from your game (once per version and card; it takes minutes)...\n'
    clancy_native_long_step "$folder" "$logs/native-setup.log" 'Shaders made' \
      setup "$(clancy_to_wine_path "$game")" "$(clancy_to_wine_path "$told")" "$stamp" "$version"
    if [[ "$CLANCY_NATIVE_RC" != 0 ]]; then
      printf 'error: the native engine could not be prepared: %s\n' "$(clancy_native_refusal "$logs/native-setup.log")" >&2
      return 1
    fi
  fi

  # The game's environment. (These are Windows paths from here on, and what is only for the usual
  # engine is left out.)
  unset CLANCY_SHADER_REPLACE CLANCY_PIPELINES_ALL CLANCY_PIPELINE_WAIT_MS CLANCY_WEATHER_FIX
  export CLANCY_HOME CLANCY_GAME_DIR CLANCY_LOG_FILE CLANCY_CONSOLE
  CLANCY_HOME="$(clancy_to_wine_path "$CLANCY_LINUX_DATA")"
  CLANCY_GAME_DIR="$(clancy_to_wine_path "$(dirname "$game")")"
  CLANCY_LOG_FILE="$(clancy_to_wine_path "$logs/native.log")"
  CLANCY_CONSOLE="$console"
  # (Without it the picture is 3840x2160 on every screen.)
  export CLANCY_DISPLAY_SIZE="${CLANCY_DISPLAY_SIZE:-host}"
  if [[ -n "${CLANCY_SHADER_THREADS:-}" && -z "${CLANCY_PRELOAD_JOBS:-}" ]]; then
    export CLANCY_PRELOAD_JOBS="$CLANCY_SHADER_THREADS"
  fi

  kept="$stamp | $(clancy_native_driver "$proton")"
  if [[ "${CLANCY_NATIVE_COMPILE:-1}" != 0 && "$(cat "$told/compiled.txt" 2>/dev/null || true)" != "$kept" ]]; then
    printf 'Compiling the pipelines for this driver (CLANCY_NATIVE_COMPILE=0 skips it; the game then stutters)...\n'
    clancy_native_long_step "$folder" "$logs/native-compile.log" 'Pipelines compiled' \
      compile "$(clancy_to_wine_path "$told")" alone
    if [[ "$CLANCY_NATIVE_RC" == 0 ]]; then
      printf '%s\n' "$kept" >"$told/compiled.txt"
    else
      # (The game goes without: it compiles what it lacks as it draws.)
      printf 'warning: not every pipeline was compiled: see %s\n' "$logs/native-compile.log" >&2
    fi
  fi
  [[ "$play" == 1 ]] || return 0

  : >"$logs/native.log"
  if [[ "${NO_TAIL:-0}" -eq 0 ]]; then
    tail -n +1 -F "$logs/native.log" 2>/dev/null &
    tail_pid=$!
  fi
  clancy_native_step "$folder" "$logs/native-out.log" clancy-game.exe
  if [[ -n "$tail_pid" ]]; then
    kill "$tail_pid" 2>/dev/null || true
    wait "$tail_pid" 2>/dev/null || true
  fi
  if [[ "$CLANCY_NATIVE_RC" != 0 ]]; then
    printf 'The native engine ended with code %s. Its log: %s\n' "$CLANCY_NATIVE_RC" "$logs/native.log" >&2
    printf 'The usual engine is still there: linux/run.sh --engine classic\n' >&2
    return 1
  fi
}
