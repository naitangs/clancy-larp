#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
SCRIPT_PATH="$SCRIPT_DIR/$(basename "${BASH_SOURCE[0]}")"
# shellcheck source=/dev/null
source "$SCRIPT_DIR/common.sh"
# shellcheck source=/dev/null
source "$SCRIPT_DIR/native.sh"

REPO_ROOT="$(clancy_repo_root)"
clancy_load_config "$REPO_ROOT"

DRY_RUN=0
RUN_SETUP=0
NO_TAIL=0
PRINT_ENV=0
PROFILE="release"
ENGINE=""
GAME_ARG=""
PASS_ARGS=()

usage() {
  cat <<'EOF'
Usage: linux/run.sh [options] [game_exe_or_dir] [-- extra clancy args...]

Launch an Xbox Series title via clancy.exe inside Proton (umu-run).

Options:
  --dry-run                Prepare without passing --execute to clancy.exe
  --setup                  Run linux/setup.sh before launching
  --profile <name>         Binary profile: release (default), diag, or tracy
  --engine <name>          classic (default) or native: the engine the Windows version uses
                           (experimental on Linux; or CLANCY_ENGINE in linux.env)
  --gpu <auto|nvidia|amd>  Override GPU vendor detection
  --no-tail                Do not stream play.log to stdout while running
  --print-env              Print resolved environment and command, then exit
  -h, --help               Show this help message
EOF
}

ORIG_ARGS=("$@")
while [[ $# -gt 0 ]]; do
  case "$1" in
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    --setup)
      RUN_SETUP=1
      shift
      ;;
    --profile)
      if [[ $# -lt 2 ]]; then
        printf 'error: --profile requires an argument.\n' >&2
        exit 1
      fi
      PROFILE="$2"
      shift 2
      ;;
    --engine)
      if [[ $# -lt 2 ]]; then
        printf 'error: --engine requires classic or native.\n' >&2
        exit 1
      fi
      ENGINE="$2"
      shift 2
      ;;
    --gpu)
      if [[ $# -lt 2 ]]; then
        printf 'error: --gpu requires auto, nvidia, or amd.\n' >&2
        exit 1
      fi
      export CLANCY_LINUX_GPU="$2"
      shift 2
      ;;
    --no-tail)
      NO_TAIL=1
      shift
      ;;
    --print-env)
      PRINT_ENV=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    --)
      shift
      PASS_ARGS+=("$@")
      break
      ;;
    -*)
      PASS_ARGS+=("$1")
      shift
      ;;
    *)
      if [[ -z "$GAME_ARG" ]]; then
        GAME_ARG="$1"
      else
        PASS_ARGS+=("$1")
      fi
      shift
      ;;
  esac
done

case "$PROFILE" in
  release|diag|tracy) ;;
  *)
    printf 'error: invalid profile "%s" (expected release, diag, or tracy).\n' "$PROFILE" >&2
    exit 1
    ;;
esac

ENGINE="${ENGINE:-${CLANCY_ENGINE:-classic}}"
case "$ENGINE" in
  classic|native) ;;
  *)
    printf 'error: invalid engine "%s" (expected classic or native).\n' "$ENGINE" >&2
    exit 1
    ;;
esac

if [[ "$RUN_SETUP" -eq 1 && "$PRINT_ENV" -eq 0 ]]; then
  "$SCRIPT_DIR/setup.sh"
fi

if [[ "$PRINT_ENV" -eq 0 ]] && ! command -v umu-run >/dev/null 2>&1; then
  clancy_reexec_in_nix "$REPO_ROOT" "$SCRIPT_PATH" "${ORIG_ARGS[@]}" || true
  printf 'error: umu-run is required to launch clancy under Proton.\n' >&2
  if [[ -f "$REPO_ROOT/flake.nix" ]]; then
    printf 'Install umu-launcher or run: nix develop "%s"\n' "$REPO_ROOT" >&2
  else
    printf 'Install umu-launcher.\n' >&2
  fi
  exit 1
fi

GAME_INPUT="${GAME_ARG:-${CLANCY_GAME_EXE:-}}"
if [[ -z "$GAME_INPUT" ]]; then
  printf 'error: no game executable specified.\n' >&2
  printf 'Pass /path/to/game_scarlett_master.exe or set CLANCY_GAME_EXE in ~/.config/clancy/linux.env.\n' >&2
  exit 1
fi

if [[ -d "$GAME_INPUT" ]]; then
  if [[ -f "$GAME_INPUT/game_scarlett_master.exe" ]]; then
    GAME_EXE="$GAME_INPUT/game_scarlett_master.exe"
  elif [[ -f "$GAME_INPUT/game/game_scarlett_master.exe" ]]; then
    GAME_EXE="$GAME_INPUT/game/game_scarlett_master.exe"
  else
    printf 'error: could not find game_scarlett_master.exe inside directory "%s".\n' "$GAME_INPUT" >&2
    exit 1
  fi
else
  GAME_EXE="$GAME_INPUT"
fi

if [[ ! -f "$GAME_EXE" ]]; then
  printf 'error: game executable not found: %s\n' "$GAME_EXE" >&2
  exit 1
fi
GAME_EXE="$(clancy_abspath "$GAME_EXE")"
GAME_DIR="$(dirname "$GAME_EXE")"

CLANCY_EXE="$REPO_ROOT/target/x86_64-pc-windows-msvc/$PROFILE/clancy.exe"
if [[ ! -f "$CLANCY_EXE" && -f "$REPO_ROOT/bin/clancy.exe" ]]; then
  # Release package layout: prebuilt binary beside the linux/ folder.
  CLANCY_EXE="$REPO_ROOT/bin/clancy.exe"
fi
if [[ ! -f "$CLANCY_EXE" ]]; then
  printf 'error: clancy.exe not found at %s\n' "$CLANCY_EXE" >&2
  printf 'Build it first with: %s/build.sh%s, or use a release package (bin/clancy.exe).\n' "$SCRIPT_DIR" "$([[ "$PROFILE" == "release" ]] || printf ' --%s' "$PROFILE")" >&2
  exit 1
fi

PROTON_DIR="$(clancy_find_proton || true)"
if [[ -z "$PROTON_DIR" ]]; then
  printf 'error: no Steam Proton installation found. Set PROTONPATH=/path/to/proton.\n' >&2
  exit 1
fi

if [[ ! -f "$WINEPREFIX/pfx/system.reg" ]]; then
  printf 'warning: Proton prefix %s is not initialized yet; run %s/setup.sh first for best results.\n' "$WINEPREFIX" "$SCRIPT_DIR" >&2
elif clancy_has_old_d3dcompiler; then
  printf 'warning: d3dcompiler_47.dll is an outdated 2013 version; run %s/setup.sh to update it for host ray tracing.\n' "$SCRIPT_DIR" >&2
elif ! clancy_has_native_d3dcompiler; then
  printf 'warning: native d3dcompiler_47.dll is not installed in %s/pfx; host ray tracing will stay disabled until %s/setup.sh runs.\n' "$WINEPREFIX" "$SCRIPT_DIR" >&2
fi

if [[ -n "${CLANCY_RESOLUTION:-}" ]]; then
  printf 'warning: CLANCY_RESOLUTION=%s is set; Xbox Series X builds allocate a fixed 64 MiB 4K backbuffer arena and can assert on lower resolutions.\n' "$CLANCY_RESOLUTION" >&2
fi

GPU_VENDOR="$(clancy_detect_gpu)"
CPUS="$(nproc 2>/dev/null || echo 8)"
PRELOAD_DEFAULT="$(( (CPUS * 3) / 4 ))"
[[ "$PRELOAD_DEFAULT" -lt 4 ]] && PRELOAD_DEFAULT=4
[[ "$PRELOAD_DEFAULT" -gt 18 ]] && PRELOAD_DEFAULT=18

DSTORAGE_DEFAULT="$(( (CPUS * 2) / 3 ))"
[[ "$DSTORAGE_DEFAULT" -lt 4 ]] && DSTORAGE_DEFAULT=4
[[ "$DSTORAGE_DEFAULT" -gt 16 ]] && DSTORAGE_DEFAULT=16

export GAMEID="${GAMEID:-umu-default}"
export PROTONPATH="$PROTON_DIR"
# When CLANCY_PIPELINE_BLOBS=0 (#732 RADV/RDNA2 workaround), avoid forcing
# vkd3d-proton's pipeline_library_app_cache unless the user set VKD3D_CONFIG.
_blobs_lower="${CLANCY_PIPELINE_BLOBS:-1}"
_blobs_lower="${_blobs_lower,,}"
if [[ "$_blobs_lower" != "0" && "$_blobs_lower" != "off" ]]; then
  export VKD3D_CONFIG="${VKD3D_CONFIG:-pipeline_library_app_cache}"
fi

export CLANCY_CACHE_DIR="${CLANCY_CACHE_DIR:-$(clancy_to_wine_path "$CLANCY_LINUX_CACHE")}"
export CLANCY_DATA_DIR="${CLANCY_DATA_DIR:-$(clancy_to_wine_path "$CLANCY_LINUX_DATA/data")}"

SHADER_REPLACE_DIR="$REPO_ROOT/target/shader-replace"
if [[ ! -d "$SHADER_REPLACE_DIR" && -d "$REPO_ROOT/bin/shader-replace" ]]; then
  # Release package layout.
  SHADER_REPLACE_DIR="$REPO_ROOT/bin/shader-replace"
fi
if [[ -d "$SHADER_REPLACE_DIR" && -z "${CLANCY_SHADER_REPLACE:-}" ]]; then
  export CLANCY_SHADER_REPLACE
  CLANCY_SHADER_REPLACE="$(clancy_to_wine_path "$SHADER_REPLACE_DIR")"
fi

export CLANCY_FRAME_RATE="${CLANCY_FRAME_RATE:-60}"
# Leave CLANCY_PRELOAD_THREADS unset unless the user chose one so clancy's
# RAM- and UMA-aware worker cap protects 16 GB systems and handhelds (#456, #755).
export CLANCY_DSTORAGE_WORKERS="${CLANCY_DSTORAGE_WORKERS:-$DSTORAGE_DEFAULT}"
export CLANCY_DSTORAGE_STAGING_MB="${CLANCY_DSTORAGE_STAGING_MB:-128}"
export CLANCY_DSTORAGE_CACHE_GB="${CLANCY_DSTORAGE_CACHE_GB:-64}"

dlss_symlinks=()
case "$GPU_VENDOR" in
  nvidia)
    export PROTON_FORCE_NVAPI="${PROTON_FORCE_NVAPI:-1}"
    export VKD3D_FILTER_DEVICE_NAME="${VKD3D_FILTER_DEVICE_NAME:-NVIDIA}"
    export DXVK_FILTER_DEVICE_NAME="${DXVK_FILTER_DEVICE_NAME:-NVIDIA}"
    export __GL_SHADER_DISK_CACHE="${__GL_SHADER_DISK_CACHE:-1}"
    export __GL_SHADER_DISK_CACHE_SKIP_CLEANUP="${__GL_SHADER_DISK_CACHE_SKIP_CLEANUP:-1}"
    export __GL_SHADER_DISK_CACHE_PATH="${__GL_SHADER_DISK_CACHE_PATH:-$CLANCY_LINUX_CACHE/gl-shader-cache}"

    if [[ -e "$CLANCY_LINUX_DLSS_DIR/nvngx_dlss.dll" ]]; then
      export CLANCY_DLSS_PATH="${CLANCY_DLSS_PATH:-$(clancy_to_wine_path "$CLANCY_LINUX_DLSS_DIR")}"
      export CLANCY_UPSCALER="${CLANCY_UPSCALER:-dlss}"
      export CLANCY_UPSCALER_SCALE="${CLANCY_UPSCALER_SCALE:-balanced}"
      export CLANCY_REFLEX="${CLANCY_REFLEX:-boost}"
      dlss_symlinks+=("$CLANCY_LINUX_DLSS_DIR/nvngx_dlss.dll")
      if [[ -e "$CLANCY_LINUX_DLSS_DIR/nvngx_dlssg.dll" ]]; then
        export CLANCY_FRAME_GENERATION="${CLANCY_FRAME_GENERATION:-2x}"
        export CLANCY_FRAME_GENERATOR="${CLANCY_FRAME_GENERATOR:-dlss}"
        dlss_symlinks+=("$CLANCY_LINUX_DLSS_DIR/nvngx_dlssg.dll")
      fi
      if [[ -e "$CLANCY_LINUX_DLSS_DIR/nvngx_dlssd.dll" ]]; then
        dlss_symlinks+=("$CLANCY_LINUX_DLSS_DIR/nvngx_dlssd.dll")
      fi
    fi
    ;;
  amd)
    export AMD_VULKAN_ICD="${AMD_VULKAN_ICD:-RADV}"
    # The glass prepass is left out for AMD's Windows compiler (amdxc64), which
    # RADV is not: keep it.
    export CLANCY_AMD_GLASS_PREPASS="${CLANCY_AMD_GLASS_PREPASS:-1}"
    # FSR 4 in place of FSR 3.1, when this Proton can (clancy_proton_has_fsr4).
    if clancy_proton_has_fsr4 "$PROTON_DIR"; then
      export PROTON_FSR4_UPGRADE="${PROTON_FSR4_UPGRADE:-1}"
    fi
    if [[ -z "${CLANCY_FSR_PATH:-}" && -f "$CLANCY_LINUX_FSR_DIR/amd_fidelityfx_loader_dx12.dll" ]]; then
      CLANCY_FSR_PATH="$(clancy_to_wine_path "$CLANCY_LINUX_FSR_DIR")"
      export CLANCY_FSR_PATH
    elif [[ -z "${CLANCY_FSR_PATH:-}" && -f "$REPO_ROOT/bin/fsr/amd_fidelityfx_loader_dx12.dll" ]]; then
      # Release package: the DLLs it ships.
      CLANCY_FSR_PATH="$(clancy_to_wine_path "$REPO_ROOT/bin/fsr")"
      export CLANCY_FSR_PATH
    fi
    if [[ "${CLANCY_RADV_TRANSFER_QUEUE:-0}" == "1" ]]; then
      case ",${RADV_EXPERIMENTAL:-}," in
        *,transfer_queue,*) ;;
        ,,) export RADV_EXPERIMENTAL="transfer_queue" ;;
        *) export RADV_EXPERIMENTAL="${RADV_EXPERIMENTAL},transfer_queue" ;;
      esac
    fi
    if [[ -n "${CLANCY_FSR_PATH:-}" ]]; then
      export CLANCY_UPSCALER="${CLANCY_UPSCALER:-fsr}"
      export CLANCY_UPSCALER_SCALE="${CLANCY_UPSCALER_SCALE:-balanced}"
    fi
    ;;
esac

PV_RW="$(clancy_collect_pv_paths \
  "$REPO_ROOT" \
  "$GAME_DIR" \
  "$CLANCY_LINUX_DATA" \
  "$CLANCY_LINUX_CACHE" \
  "$WINEPREFIX" \
  "$CLANCY_LINUX_DLSS_DIR" \
  "${dlss_symlinks[@]}")"
if [[ -n "$PV_RW" ]]; then
  export PRESSURE_VESSEL_FILESYSTEMS_RW="$PV_RW"
fi

CLANCY_EXE_WIN="$(clancy_to_wine_path "$CLANCY_EXE")"
GAME_EXE_WIN="$(clancy_to_wine_path "$GAME_EXE")"
LOG_WIN="$(clancy_to_wine_path "$CLANCY_LINUX_LOG")"

RUN_ARGS=("run" "$GAME_EXE_WIN")
if [[ "$DRY_RUN" -eq 0 ]]; then
  RUN_ARGS+=("--execute")
fi
RUN_ARGS+=("${PASS_ARGS[@]}")

if [[ "$PRINT_ENV" -eq 1 ]]; then
  cat <<EOF
Engine:                       $ENGINE
GPU vendor:                   $GPU_VENDOR
PROTONPATH:                   $PROTONPATH
WINEPREFIX:                   $WINEPREFIX
CLANCY_LINUX_DATA:              $CLANCY_LINUX_DATA
CLANCY_LINUX_CACHE:             $CLANCY_LINUX_CACHE
PRESSURE_VESSEL_FILESYSTEMS_RW=${PRESSURE_VESSEL_FILESYSTEMS_RW:-}
CLANCY_CACHE_DIR:               $CLANCY_CACHE_DIR
CLANCY_DATA_DIR:                $CLANCY_DATA_DIR
CLANCY_SHADER_REPLACE:          ${CLANCY_SHADER_REPLACE:-}
CLANCY_DLSS_PATH:               ${CLANCY_DLSS_PATH:-}
CLANCY_UPSCALER:                ${CLANCY_UPSCALER:-}
CLANCY_UPSCALER_SCALE:          ${CLANCY_UPSCALER_SCALE:-}
CLANCY_FRAME_GENERATION:        ${CLANCY_FRAME_GENERATION:-}
CLANCY_FRAME_GENERATOR:         ${CLANCY_FRAME_GENERATOR:-}
CLANCY_REFLEX:                  ${CLANCY_REFLEX:-}
CLANCY_DISPLAY_MODE:            ${CLANCY_DISPLAY_MODE:-}
CLANCY_PRELOAD_THREADS:         ${CLANCY_PRELOAD_THREADS:-}
CLANCY_DSTORAGE_WORKERS:        ${CLANCY_DSTORAGE_WORKERS:-}
CLANCY_EXE_WIN:                 $CLANCY_EXE_WIN
GAME_EXE_WIN:                 $GAME_EXE_WIN
LOG_WIN:                      $LOG_WIN
EOF
  exit 0
fi

mkdir -p "$(dirname "$CLANCY_LINUX_LOG")" "$CLANCY_LINUX_DATA/data" "$CLANCY_LINUX_CACHE/gl-shader-cache"
: > "$CLANCY_LINUX_LOG"

BATCH_ARGS=()
for arg in "${RUN_ARGS[@]}"; do
  # Quote any argument that contains spaces for cmd.exe.
  if [[ "$arg" == *[[:space:]]* ]]; then
    BATCH_ARGS+=("\"$arg\"")
  else
    BATCH_ARGS+=("$arg")
  fi
done

BATCH_FILE="$(mktemp -p "$CLANCY_LINUX_CACHE" clancy-launch.XXXXXX.cmd)"
BATCH_WIN="$(clancy_to_wine_path "$BATCH_FILE")"

cat > "$BATCH_FILE" <<EOF
@echo off
"$CLANCY_EXE_WIN" ${BATCH_ARGS[*]} > "$LOG_WIN" 2>&1
set CLANCY_RC=%ERRORLEVEL%
echo [clancy exited with code %CLANCY_RC%] >> "$LOG_WIN"
exit /b %CLANCY_RC%
EOF

TAIL_PID=""
cleanup() {
  clancy_inhibit_idle_stop
  if [[ -n "$TAIL_PID" ]]; then
    kill "$TAIL_PID" 2>/dev/null || true
    wait "$TAIL_PID" 2>/dev/null || true
  fi
  rm -f "$BATCH_FILE"
}
trap cleanup EXIT

if [[ "$NO_TAIL" -eq 0 && "$ENGINE" == classic ]]; then
  tail -n +1 -f "$CLANCY_LINUX_LOG" &
  TAIL_PID=$!
fi

if [[ "$DRY_RUN" -eq 0 ]]; then
  clancy_inhibit_idle_start || true
fi

# AMD's FidelityFX frame generation reads the Windows build and does not start on a Windows 10
# build, which is what a Proton prefix reports ("the context could not be made (FidelityFX 6)").
# Report Windows 11 to clancy.exe only (Wine's per-program setting), once per prefix.
# CLANCY_WIN11=0 leaves the prefix as it is.
if [[ "$DRY_RUN" -eq 0 && "$GPU_VENDOR" == "amd" && -n "${CLANCY_FSR_PATH:-}" && "${CLANCY_WIN11:-1}" != "0" ]]     && ! clancy_has_win11_appdefault "$WINEPREFIX/pfx/user.reg"; then
  printf 'Reporting Windows 11 to clancy.exe for FSR frame generation (CLANCY_WIN11=0 skips this)...
'
  if ! umu-run reg add 'HKCU\Software\Wine\AppDefaults\clancy.exe' /v Version /t REG_SZ /d win11 /f >/dev/null 2>&1; then
    printf 'warning: could not set Windows 11 for clancy.exe: FSR frame generation may not start.
' >&2
  fi
fi

if [[ "$ENGINE" == native ]]; then
  # The same per-program setting for the native engine's game.
  if [[ "$DRY_RUN" -eq 0 && "$GPU_VENDOR" == "amd" && -n "${CLANCY_FSR_PATH:-}" && "${CLANCY_WIN11:-1}" != "0" ]] &&
    ! clancy_has_win11_appdefault "$WINEPREFIX/pfx/user.reg" clancy-game; then
    umu-run reg add 'HKCU\Software\Wine\AppDefaults\clancy-game.exe' /v Version /t REG_SZ /d win11 /f >/dev/null 2>&1 ||
      printf 'warning: could not set Windows 11 for clancy-game.exe: FSR frame generation may not start.\n' >&2
  fi
  CONSOLE="${CLANCY_CONSOLE:-series-x}"
  for ((i = 0; i < ${#PASS_ARGS[@]}; i++)); do
    if [[ "${PASS_ARGS[i]}" == --console ]]; then
      CONSOLE="${PASS_ARGS[i + 1]:-$CONSOLE}"
    fi
  done
  RC=0
  clancy_native_play "$(dirname "$CLANCY_EXE")/native" "$GAME_EXE" "$PROTON_DIR" "$CONSOLE" "$((1 - DRY_RUN))" || RC=$?
  exit "$RC"
fi

set +e
umu-run cmd /c "$BATCH_WIN"
UMU_RC=$?
set -e

sleep 0.2
CLANCY_RC="$(sed -n 's/^\[clancy exited with code \([0-9-]*\)\].*/\1/p' "$CLANCY_LINUX_LOG" | tail -n 1 | tr -d '\r')"

# A run that ended before its first frame (#4000): say what is known and which
# Proton to try, whatever the exit status was.
clancy_no_first_frame_hint "$CLANCY_LINUX_LOG" "$PROTON_DIR"

if [[ "$UMU_RC" -ne 0 ]]; then
  exit "$UMU_RC"
fi
if [[ -n "$CLANCY_RC" && "$CLANCY_RC" -ne 0 ]]; then
  exit "$CLANCY_RC"
fi
