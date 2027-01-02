#!/usr/bin/env bash
# Builds the downloadable optional runtime addon archives for this machine (Linux, macOS, and Windows under Git
# Bash), with the exact names the addon manager downloads (apps/engine/crates/bento-adapters/src/runtime/addon_manager.rs):
#
#   bento-ocr-<os>-<arch>.tar.gz            Rust `bento-ocr` (apps/engine/crates/bento-ocr) + ONNX Runtime + models
#   bento-faces-<os>-<arch>.tar.gz          Rust `bento-faces` (apps/engine/crates/bento-faces) + ONNX Runtime + models
#   bento-pets-<os>-<arch>.tar.gz           Rust `bento-pets` (the same crate) + ONNX Runtime + models
#   bento-llama-server-<os>-<arch>.tar.gz   scripts/build-llama-server.sh output (pinned llama.cpp)
#
# <os>-<arch> are Node's names (linux|darwin|win32, x64|arm64); Windows archives are .zip. Each executable is
# smoke-tested before it is archived. `bento-release build` runs this as its `addons` component.
#
#   scripts/build-addons.sh [--out dist/addons] [--only ocr|faces|pets|llama-server|all, or a comma-separated list]
#
# OCR archive layout (one top-level folder; the addon manager installs the folder holding the executable):
#   bento-ocr/bento-ocr[.exe]            release build of the bento-ocr crate (libheif not linked)
#   bento-ocr/<ONNX Runtime library>     libonnxruntime.so | libonnxruntime.dylib | onnxruntime.dll, loaded at run time
#   bento-ocr/models/*.onnx              RapidOCR 3.9.0 default models (PP-OCRv6 small det/rec, mobile v2.0 cls)
#   bento-ocr/licenses/                  ONNX Runtime license and notices, model notice
#   bento-ocr/bento-ocr.json             pins of the bundled runtime and models
# Downloads (the RapidOCR wheel the models come from, ONNX Runtime) are pinned by SHA-256 and cached in
# BENTO_OCR_CACHE (default ~/.cache/bento/ocr).
#
# Faces archive layout (same rules):
#   bento-faces/bento-faces[.exe]        release build of the bento-faces crate
#   bento-faces/<ONNX Runtime library>   the same pinned ONNX Runtime as the OCR addon
#   bento-faces/models/*.onnx            OpenCV Zoo YuNet 2026may (MIT) and SFace 2021dec (Apache-2.0)
#   bento-faces/licenses/                ONNX Runtime license, model notice
#   bento-faces/bento-faces.json         pins of the bundled runtime and models
#
# Pets archive layout: the same as faces under bento-pets/, with the bento-pets binary of the bento-faces crate,
# bento-pets.json, and as models RF-DETR nano and AvitoTech's DINOv2-small for animal identification (Apache-2.0).
set -euo pipefail
# A failing command under `set -e` otherwise exits without saying which one.
trap 'rc=$?; echo "$(basename "$0"): line $LINENO: \"$BASH_COMMAND\" exited $rc" >&2' ERR

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="$REPO_ROOT/dist/addons"
ONLY="all"
CACHE="${BENTO_OCR_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/bento/ocr}"

# RapidOCR 3.9.0 (the version the Python helper used): its wheel ships the default models.
RAPIDOCR_WHEEL_URL="https://files.pythonhosted.org/packages/b6/e0/3d3c394448c3527aa99b858647b5404110c5e30a5549f9e2bc4c645bb6b8/rapidocr-3.9.0-py3-none-any.whl"
RAPIDOCR_WHEEL_SHA256="f9e624d11315aa1ffe8ecf486a9ae7c2f7bef741d25a1e508fc5e25cb75dfed5"
# Face models (docs/research/face-models-2026.md): name sha256 url. YuNet's dynamic-shape 2026may export is only in the
# opencv_zoo repository (Git LFS); SFace comes from Hugging Face at a fixed revision.
FACE_MODELS=(
  "face_detection_yunet_2026may.onnx ebafce4e3c118d6554634be5c27ab333b4c047a9a8c3faf1d7cf93101c22f0f0 https://media.githubusercontent.com/media/opencv/opencv_zoo/main/models/face_detection_yunet/face_detection_yunet_2026may.onnx"
  "face_recognition_sface_2021dec.onnx 0ba9fbfa01b5270c96627c4ef784da859931e02f04419c829e83484087c34e79 https://huggingface.co/opencv/face_recognition_sface/resolve/3d7082438a6e4551e840c9b2bb60b71e8da4b524/face_recognition_sface_2021dec.onnx"
)
# Pet models (docs/research/pet-models-2027.md, which also says how to build the identifier): name sha256 url.
PET_MODELS=(
  "pet_detection_rfdetr_nano_uint8.onnx 2981aa0a57781c0f1a5be171c3fded504c38fe8611326bc5e3d0f8a2e9a57085 https://huggingface.co/onnx-community/rfdetr_nano-ONNX/resolve/eae21cee0687a91bcf9fa071605c48d7705d2d91/onnx/model_uint8.onnx"
  "pet_identification_dinov2s_uint8.onnx f9d604fd86795e42395395dfdc753dee54a54808f66c7a4972239b52b9aec8f5 https://github.com/invrnt/bento/releases/download/models-pets-1/pet_identification_dinov2s_uint8.onnx"
)
# name sha256 (also published at modelscope.cn/models/RapidAI/RapidOCR, revision v3.9.0, onnx/PP-OCRv6 and PP-OCRv4/cls)
OCR_MODELS=(
  "PP-OCRv6_det_small.onnx 090f04abcd9d9a7498bc4ebf677e4cb9bdce1fe4197ddb7e529f1ef44e1ff94f"
  "PP-OCRv6_rec_small.onnx 6f327246b50388f3c176ae304bd95767ea6dc0c9ae92153ef8cbe210b3c14884"
  "ch_ppocr_mobile_v2.0_cls_mobile.onnx e47acedf663230f8863ff1ab0e64dd2d82b838fceb5957146dab185a89d6215c"
)
# ONNX Runtime (microsoft/onnxruntime GitHub release CPU builds). ort 2.0.0-rc.15 is built with api-23, so 1.23+
# loads; macOS stays on 1.23.2: the last release with an x86_64 macOS build, and 1.31.1 on Apple silicon misread the
# smoke image ("BEN 0026" for "BENTO OCR 2026") where Linux arm64 reads it.
ort_pin() {
  case "$1" in
    linux-x64) echo "1.31.1 onnxruntime-linux-x64-1.31.1.tgz c849e36a1ef3e22d4ff217b9d1ce4a3cf5b9467b975610913ae959ad5b16bdc9" ;;
    linux-arm64) echo "1.31.1 onnxruntime-linux-aarch64-1.31.1.tgz 5317505e2da99be65f8e2775ba3c2afd6d2961fd78aba1bd8f56159f48820c78" ;;
    darwin-arm64) echo "1.23.2 onnxruntime-osx-arm64-1.23.2.tgz b4d513ab2b26f088c66891dbbc1408166708773d7cc4163de7bdca0e9bbb7856" ;;
    darwin-x64) echo "1.23.2 onnxruntime-osx-x86_64-1.23.2.tgz d10359e16347b57d9959f7e80a225a5b4a66ed7d7e007274a15cae86836485a6" ;;
    win32-x64) echo "1.31.1 onnxruntime-win-x64-1.31.1.zip 5869e26bb25314375f2d5ef1877e3ea06b1543d6c710e6e4a1ec2f7177ab4b2c" ;;
    win32-arm64) echo "1.31.1 onnxruntime-win-arm64-1.31.1.zip 817f4129073f84f81cde3ff92b1a4e06d007691e7208deed08a8b6d6df143f7f" ;;
    *) return 1 ;;
  esac
}

die() { echo "build-addons: $*" >&2; exit 1; }

while [ $# -gt 0 ]; do
  case "$1" in
    --out) OUT="${2:?--out needs a directory}"; shift 2 ;;
    --only) ONLY="${2:?--only needs ocr|faces|pets|llama-server|all}"; shift 2 ;;
    -h|--help) sed -n '2,14p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument $1" ;;
  esac
done
case "$ONLY" in
  all) ONLY="ocr,faces,pets,llama-server" ;;
esac
IFS=',' read -r -a ADDONS <<<"$ONLY"
for addon in "${ADDONS[@]}"; do
  case "$addon" in
    ocr|faces|pets|llama-server) ;;
    *) die "--only must be ocr, faces, pets, llama-server, all, or a comma-separated list of them" ;;
  esac
done

WINDOWS=0
case "$(uname -s)" in
  Linux) OS_NAME="linux" ;;
  Darwin) OS_NAME="darwin" ;;
  MINGW*|MSYS*|CYGWIN*) OS_NAME="win32"; WINDOWS=1 ;;
  *) die "unsupported OS: $(uname -s)" ;;
esac
case "$(uname -m)" in
  x86_64|amd64) ARCH_NAME="x64" ;;
  aarch64|arm64) ARCH_NAME="arm64" ;;
  *) die "unsupported architecture: $(uname -m)" ;;
esac
TARGET="${OS_NAME}-${ARCH_NAME}"
if [ "$WINDOWS" = 1 ]; then EXE=".exe"; EXT="zip"; else EXE=""; EXT="tar.gz"; fi
mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"
# macOS tar would otherwise add AppleDouble `._*` entries for extended attributes.
export COPYFILE_DISABLE=1

if command -v sha256sum >/dev/null 2>&1; then
  SHA256=(sha256sum)
elif command -v shasum >/dev/null 2>&1; then
  SHA256=(shasum -a 256)
else
  die "neither sha256sum nor shasum is installed"
fi
sha256_of() { "${SHA256[@]}" "$1" | awk '{print $1}'; }

# fetch URL SHA256 DEST: downloads into the cache once; the digest is checked on every use.
fetch() {
  local url="$1" digest="$2" dest="$3"
  if [ ! -f "$dest" ] || [ "$(sha256_of "$dest")" != "$digest" ]; then
    mkdir -p "$(dirname "$dest")"
    curl -fsSL --retry 3 -o "$dest.part" "$url" || die "download failed: $url"
    mv "$dest.part" "$dest"
  fi
  [ "$(sha256_of "$dest")" = "$digest" ] || die "checksum mismatch for $url"
}

# windows_tar: Windows' own bsdtar. It writes and reads .zip files; Git Bash's GNU tar does neither.
windows_tar() { echo "$(cygpath -u "${SYSTEMROOT:-C:\\Windows}")/System32/tar.exe"; }

# unzip_to ARCHIVE DIR [MEMBER STRIP]: extracts a .zip, or only MEMBER without its first STRIP folders. Git for
# Windows no longer ships unzip (GitHub's windows-2025 image 20261207), so Windows uses its own bsdtar instead.
unzip_to() {
  local archive="$1" dir="$2" member="${3:-}" strip="${4:-0}"
  mkdir -p "$dir"
  if [ "$WINDOWS" = 1 ]; then
    "$(windows_tar)" -x -f "$(cygpath -w "$archive")" -C "$(cygpath -w "$dir")" --strip-components "$strip" \
      ${member:+"$member"} || die "could not extract $archive"
  elif [ -n "$member" ]; then
    unzip -q -o -j "$archive" "$member" -d "$dir" || die "could not extract $member from $archive"
  else
    unzip -q -o "$archive" -d "$dir" || die "could not extract $archive"
  fi
}

# archive_dir PARENT NAME ARCHIVE: NAME/ under PARENT as a .tar.gz, or a .zip on Windows.
archive_dir() {
  local parent="$1" name="$2" archive="$3"
  rm -f "$archive"
  if [ "$WINDOWS" = 1 ]; then
    # Windows' own bsdtar writes standard `/` entry names (Windows PowerShell's Compress-Archive wrote
    # `bento-ocr\bento-ocr.exe`, which the release check and strict unzippers do not see as a folder).
    "$(windows_tar)" -a -c -f "$(cygpath -w "$archive")" -C "$(cygpath -w "$parent")" "$name" \
      || die "could not write $archive"
  else
    tar -czf "$archive" -C "$parent" "$name"
  fi
}

# stage_ort WORK STAGE: the pinned ONNX Runtime library, its license and third-party notices into STAGE.
stage_ort() {
  local work="$1" stage="$2" pin ort_version ort_asset ort_sha
  pin="$(ort_pin "$TARGET")" || die "no ONNX Runtime build pinned for $TARGET"
  read -r ort_version ort_asset ort_sha <<<"$pin"
  mkdir -p "$work/ort" "$stage/licenses"
  local ort_archive="$CACHE/$ort_asset"
  fetch "https://github.com/microsoft/onnxruntime/releases/download/v${ort_version}/${ort_asset}" "$ort_sha" "$ort_archive"
  local ort_root="$work/ort/${ort_asset%.*}"
  case "$ort_asset" in
    *.zip) unzip_to "$ort_archive" "$work/ort" ;;
    *) tar -xzf "$ort_archive" -C "$work/ort"; ort_root="$work/ort/${ort_asset%.tgz}" ;;
  esac
  [ -d "$ort_root" ] || die "unexpected ONNX Runtime archive layout in $ort_asset"
  case "$OS_NAME" in
    linux) cp -L "$ort_root/lib/libonnxruntime.so" "$stage/libonnxruntime.so" ;;
    darwin) cp -L "$ort_root/lib/libonnxruntime.dylib" "$stage/libonnxruntime.dylib" ;;
    win32) cp "$ort_root/lib/onnxruntime.dll" "$stage/onnxruntime.dll" ;;
  esac
  cp "$ort_root/LICENSE" "$stage/licenses/onnxruntime-LICENSE.txt"
  cp "$ort_root/ThirdPartyNotices.txt" "$stage/licenses/onnxruntime-ThirdPartyNotices.txt"
}

build_ocr() {
  local work="$OUT/.work-ocr"
  local stage="$work/bento-ocr"
  rm -rf "$work"
  mkdir -p "$stage/models" "$stage/licenses" "$work/ort"

  # 1. The binary. Only this package is built, so bento-adapters' default `heif` feature (libheif) stays off.
  (cd "$REPO_ROOT/apps/engine" && cargo build --release --locked -p bento-ocr)
  cp "$REPO_ROOT/apps/engine/target/release/bento-ocr$EXE" "$stage/"

  # 2. Models, from the pinned RapidOCR wheel.
  local wheel="$CACHE/rapidocr-3.9.0-py3-none-any.whl"
  fetch "$RAPIDOCR_WHEEL_URL" "$RAPIDOCR_WHEEL_SHA256" "$wheel"
  local entry name digest
  for entry in "${OCR_MODELS[@]}"; do
    read -r name digest <<<"$entry"
    unzip_to "$wheel" "$stage/models" "rapidocr/models/$name" 2
    [ "$(sha256_of "$stage/models/$name")" = "$digest" ] || die "checksum mismatch for model $name"
  done

  # 3. ONNX Runtime.
  stage_ort "$work" "$stage"
  local pin ort_version ort_asset ort_sha
  pin="$(ort_pin "$TARGET")"
  read -r ort_version ort_asset ort_sha <<<"$pin"
  cat >"$stage/licenses/MODELS.txt" <<'EOF'
models/*.onnx: PaddleOCR PP-OCRv6 small text detection and recognition and PP-OCR mobile v2.0 text direction
classification models (PaddlePaddle authors, Apache-2.0, https://github.com/PaddlePaddle/PaddleOCR), as converted
to ONNX and distributed by RapidOCR 3.9.0 (RapidAI, Apache-2.0, https://github.com/RapidAI/RapidOCR).
EOF
  cat >"$stage/bento-ocr.json" <<EOF
{
  "target": "$TARGET",
  "onnxruntime": {"version": "$ort_version", "asset": "$ort_asset", "sha256": "$ort_sha"},
  "models": {"source": "rapidocr 3.9.0", "wheel_sha256": "$RAPIDOCR_WHEEL_SHA256"}
}
EOF

  # 4. Smoke: real OCR on a known image with the environment the engine gives the helper (no BENTO_OCR_*),
  # so the binary must find the runtime and the models next to itself.
  local smoke
  smoke="$(env -u BENTO_OCR_MODELS_DIR -u BENTO_OCR_ONNXRUNTIME -u ORT_DYLIB_PATH \
    "$stage/bento-ocr$EXE" "$REPO_ROOT/scripts/fixtures/ocr-smoke.png")" \
    || die "smoke test failed: bento-ocr exited non-zero"
  case "$smoke" in
    *"BENTO OCR"*) echo "build-addons: bento-ocr read: $smoke" ;;
    *) die "smoke test failed: bento-ocr did not read scripts/fixtures/ocr-smoke.png ($smoke)" ;;
  esac
  if [ "$OS_NAME" = linux ] && command -v ldd >/dev/null 2>&1 && ldd "$stage/bento-ocr" | grep -q libheif; then
    die "bento-ocr links libheif; build it alone (-p bento-ocr) so bento-adapters' heif feature stays off"
  fi

  archive_dir "$work" bento-ocr "$OUT/bento-ocr-${TARGET}.${EXT}"
  rm -rf "$work"
  echo "build-addons: wrote $OUT/bento-ocr-${TARGET}.${EXT}"
}

# build_people_helper ADDON UPPER MODEL...: bento-ADDON, a binary of the bento-faces crate, with its models (entries of
# "name sha256 url") and the notice about them read from stdin. UPPER is ADDON in capitals, for its variables.
build_people_helper() {
  local addon="$1" upper="$2"
  shift 2
  local helper="bento-$addon" notice
  notice="$(cat)"
  local work="$OUT/.work-$addon"
  local stage="$work/$helper"
  rm -rf "$work"
  mkdir -p "$stage/models" "$stage/licenses"

  # 1. The binary, built alone like bento-ocr (libheif stays off).
  (cd "$REPO_ROOT/apps/engine" && cargo build --release --locked -p bento-faces --bin "$helper" </dev/null)
  cp "$REPO_ROOT/apps/engine/target/release/$helper$EXE" "$stage/"

  # 2. Models, pinned by SHA-256.
  local entry name digest url pins=""
  for entry in "$@"; do
    read -r name digest url <<<"$entry"
    fetch "$url" "$digest" "$CACHE/$addon/$name"
    cp "$CACHE/$addon/$name" "$stage/models/$name"
    pins="$pins${pins:+, }\"$name\": \"$digest\""
  done

  # 3. ONNX Runtime and notices.
  stage_ort "$work" "$stage"
  printf '%s\n' "$notice" >"$stage/licenses/MODELS.txt"
  local pin
  pin="$(ort_pin "$TARGET")"
  printf '{\n  "onnxruntime": "%s",\n  "models": {%s}\n}\n' "${pin%% *}" "$pins" >"$stage/$helper.json"

  # 4. Smoke: the runtime and both models load with the environment the engine gives the helper.
  env -u "BENTO_${upper}_MODELS_DIR" -u "BENTO_${upper}_ONNXRUNTIME" -u ORT_DYLIB_PATH "$stage/$helper$EXE" --check \
    | grep -q '"ok"' || die "smoke test failed: $helper --check"
  if [ "$OS_NAME" = linux ] && command -v ldd >/dev/null 2>&1 && ldd "$stage/$helper" | grep -q libheif; then
    die "$helper links libheif; build it alone (-p bento-faces)"
  fi

  archive_dir "$work" "$helper" "$OUT/$helper-${TARGET}.${EXT}"
  rm -rf "$work"
  echo "build-addons: wrote $OUT/$helper-${TARGET}.${EXT}"
}

build_faces() {
  build_people_helper faces FACES "${FACE_MODELS[@]}" <<'NOTICE'
models/face_detection_yunet_2026may.onnx: YuNet face detector (Shiqi Yu and contributors, MIT,
https://github.com/opencv/opencv_zoo/tree/main/models/face_detection_yunet).
models/face_recognition_sface_2021dec.onnx: SFace face recognition (Yaoyao Zhong and Weihong Deng, Apache-2.0,
https://github.com/opencv/opencv_zoo/tree/main/models/face_recognition_sface).
NOTICE
}

build_pets() {
  build_people_helper pets PETS "${PET_MODELS[@]}" <<'NOTICE'
models/pet_detection_rfdetr_nano_uint8.onnx: RF-DETR nano object detector (Roboflow, Apache-2.0,
https://github.com/roboflow/rf-detr), converted to ONNX and quantized to 8 bits by onnx-community
(https://huggingface.co/onnx-community/rfdetr_nano-ONNX).
models/pet_identification_dinov2s_uint8.onnx: DINO-v2-small for animal identification (AvitoTech, Apache-2.0,
https://huggingface.co/AvitoTech/DINO-v2-small-for-animal-identification), based on DINOv2 (Meta AI, Apache-2.0,
https://github.com/facebookresearch/dinov2). Modified by Bento: exported to ONNX and quantized to 8 bits.
NOTICE
}

build_llama() {
  local llama_dir="$REPO_ROOT/dist/llama-server/$TARGET"
  # A no-op when the folder already matches the pinned llama.cpp build.
  if [ "$WINDOWS" = 1 ]; then
    powershell -NoProfile -ExecutionPolicy Bypass -File "$(cygpath -w "$REPO_ROOT/scripts/build-llama-server.ps1")" \
      -Out "$(cygpath -w "$llama_dir")" >/dev/null
  else
    bash "$REPO_ROOT/scripts/build-llama-server.sh" --out "$llama_dir" >/dev/null
  fi
  [ -f "$llama_dir/llama-server$EXE" ] || die "the llama-server build did not produce $llama_dir/llama-server$EXE"
  "$llama_dir/llama-server$EXE" --version >/dev/null 2>&1 || die "smoke test failed: llama-server --version"
  archive_dir "$(dirname "$llama_dir")" "$(basename "$llama_dir")" "$OUT/bento-llama-server-${TARGET}.${EXT}"
  echo "build-addons: wrote $OUT/bento-llama-server-${TARGET}.${EXT}"
}

for addon in "${ADDONS[@]}"; do
  case "$addon" in
    ocr) build_ocr ;;
    faces) build_faces ;;
    pets) build_pets ;;
    llama-server) build_llama ;;
  esac
done

(
  cd "$OUT"
  shopt -s nullglob
  archives=(bento-*.tar.gz bento-*.zip)
  [ ${#archives[@]} -gt 0 ] || die "no archives in $OUT"
  "${SHA256[@]}" "${archives[@]}" > SHA256SUMS
)
echo "build-addons: updated $OUT/SHA256SUMS"
