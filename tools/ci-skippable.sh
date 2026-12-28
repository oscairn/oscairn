#!/bin/sh
# Reads the names of the files a change touches, one per line, and prints build=false when none of them can
# change what a CI build or test does (the build jobs are then skipped), else build=true. No names: build=true.
#
# Can not matter to the builds: Markdown anywhere, notes/, .trail/ (the repository's own index) and the screenshots
# in docs/images/. docs/'s schemas (.json) are read by tests, so they build. ui/ is not in the list: a change there
# runs the ui-rust job (--ui) and skips the core builds only if it touches nothing else.
#   tools/ci-skippable.sh            names on stdin: build=true|false (the core builds)
#   tools/ci-skippable.sh --ui       names on stdin: ui=true|false (the ui-rust job: ui/, what ui/build.rs embeds
#                                    from hosts/common/profiles and themes, hosts/standalone/icons, and .github/, the workflow itself)
#   tools/ci-skippable.sh --daw      names on stdin: daw=true|false (daw-formats: hosts/plugin-*, sdk/, core/, build system)
#   tools/ci-skippable.sh --standalone names on stdin: standalone=true|false (standalone-launch: ui/, hosts/standalone/, hosts/common/, core/, build system)
#   tools/ci-skippable.sh --core     names on stdin: core=true|false (rust-sanitizer & control-rust: core/, hosts/audio/, hosts/common/, docs/*.json, build system)
#   tools/ci-skippable.sh --fantom   names on stdin: fantom=true|false (the devices-fantom-start tests: devices/roland-fantom0/, os/, .github/)
#   tools/ci-skippable.sh --windows  names on stdin: windows=true|false (windows MSVC: skips Linux/FANTOM-only, ui-only, and docs-only changes)
#   tools/ci-skippable.sh --https-macos names on stdin: https_macos=true|false (macOS trusted-cert HTTPS: HTTP/TLS/repository code and Cargo manifests)
#   tools/ci-skippable.sh --self-test
set -eu

decide() {
  awk 'BEGIN { n = 0; build = 0 }
    NF == 0 { next }
    { n++ }
    $0 ~ /\.md$/ || $0 ~ /^notes\// || $0 ~ /^\.trail\// || $0 ~ /^docs\/images\// { next }
    { build = 1 }
    END { print (n == 0 || build) ? "build=true" : "build=false" }'
}

decide_ui() {
  awk 'BEGIN { n = 0; ui = 0 }
    NF == 0 { next }
    { n++ }
    $0 ~ /^ui\// || $0 ~ /^hosts\/(common\/(profiles|themes)|standalone\/icons)\// || $0 ~ /^\.github\// { ui = 1 }
    END { print (n == 0 || ui) ? "ui=true" : "ui=false" }'
}

decide_daw() {
  awk 'BEGIN { n = 0; v = 0 }
    NF == 0 { next }
    { n++ }
    $0 ~ /^hosts\/plugin-/ || $0 ~ /^sdk\// || $0 ~ /^core\// || $0 ~ /^CMakeLists\.txt$/ || $0 ~ /^cmake\// || $0 ~ /^tools\// || $0 ~ /^\.github\// { v = 1 }
    END { print (n == 0 || v) ? "daw=true" : "daw=false" }'
}

decide_standalone() {
  awk 'BEGIN { n = 0; v = 0 }
    NF == 0 { next }
    { n++ }
    $0 ~ /^ui\// || $0 ~ /^hosts\/(standalone|common)\// || $0 ~ /^core\// || $0 ~ /^CMakeLists\.txt$/ || $0 ~ /^cmake\// || $0 ~ /^tools\// || $0 ~ /^\.github\// { v = 1 }
    END { print (n == 0 || v) ? "standalone=true" : "standalone=false" }'
}

decide_core() {
  awk 'BEGIN { n = 0; v = 0 }
    NF == 0 { next }
    { n++ }
    $0 ~ /^core\// || $0 ~ /^hosts\/(audio|common)\// || $0 ~ /^docs\/.*\.json$/ || $0 ~ /^CMakeLists\.txt$/ || $0 ~ /^cmake\// || $0 ~ /^tools\// || $0 ~ /^\.github\// { v = 1 }
    END { print (n == 0 || v) ? "core=true" : "core=false" }'
}

decide_fantom() {
  awk 'BEGIN { n = 0; v = 0 }
    NF == 0 { next }
    { n++ }
    $0 ~ /^devices\/roland-fantom0\// || $0 ~ /^os\// || $0 ~ /^\.github\// { v = 1 }
    END { print (n == 0 || v) ? "fantom=true" : "fantom=false" }'
}

decide_windows() {
  awk 'BEGIN { n = 0; v = 0 }
    NF == 0 { next }
    { n++ }
    $0 ~ /\.md$/ || $0 ~ /^notes\// || $0 ~ /^\.trail\// || $0 ~ /^docs\/images\// || $0 ~ /^os\// || $0 ~ /^hosts\/(fantom|linux)/ || $0 ~ /^ui\// { next }
    { v = 1 }
    END { print (n == 0 || v) ? "windows=true" : "windows=false" }'
}

decide_https_macos() {
  awk 'BEGIN { n = 0; v = 0 }
    NF == 0 { next }
    { n++ }
    $0 ~ /^core\/control\/rust\/src\/files\/web/ || $0 ~ /^core\/control\/rust\/src\/rpc\/repo/ || $0 ~ /^core\/(control\/rust\/)?Cargo\.(toml|lock)$/ || $0 ~ /^hosts\/audio\/rust\// || $0 ~ /^\.github\/workflows\/ci\.yml$/ { v = 1 }
    END { print (n == 0 || v) ? "https_macos=true" : "https_macos=false" }'
}

case "${1:-}" in
  --ui) decide_ui; exit ;;
  --daw) decide_daw; exit ;;
  --standalone) decide_standalone; exit ;;
  --core) decide_core; exit ;;
  --fantom) decide_fantom; exit ;;
  --windows) decide_windows; exit ;;
  --https-macos) decide_https_macos; exit ;;
esac

if [ "${1:-}" = "--self-test" ]; then
  check_fn() { [ "$(printf '%s\n' "$3" | "$1")" = "$2" ] || { echo "self-test failed ($1): $3 gave $(printf '%s\n' "$3" | "$1"), expected $2" >&2; exit 1; }; }
  checkui() { check_fn decide_ui "ui=$1" "$2"; }
  checkui true 'ui/src/main.rs'
  checkui true 'hosts/common/themes/default/theme.json'
  checkui true '.github/workflows/ci.yml'
  checkui false 'core/engine/rust/src/graph.rs'
  checkui true 'hosts/standalone/icons/undo-2.svg'
  checkui false 'docs/releasing.md'
  checkui true ''
  check_fn decide_daw 'daw=true' 'hosts/plugin-clap/rust/src/lib.rs'
  check_fn decide_daw 'daw=true' 'core/engine/rust/src/graph.rs'
  check_fn decide_daw 'daw=true' 'sdk/cmake/daw-formats.cmake'
  check_fn decide_daw 'daw=true' 'sdk/cmake/standalone.cmake'
  check_fn decide_daw 'daw=false' 'ui/src/main.rs'
  check_fn decide_daw 'daw=false' 'os/fantom/go.sh'
  check_fn decide_standalone 'standalone=true' 'ui/src/main.rs'
  check_fn decide_standalone 'standalone=true' 'hosts/standalone/main.rs'
  check_fn decide_standalone 'standalone=false' 'hosts/plugin-clap/rust/src/lib.rs'
  check_fn decide_standalone 'standalone=false' 'os/fantom/go.sh'
  check_fn decide_core 'core=true' 'core/engine/rust/src/graph.rs'
  check_fn decide_core 'core=true' 'hosts/audio/rust/src/lib.rs'
  check_fn decide_core 'core=true' 'hosts/common/rust/src/profile.rs'
  check_fn decide_core 'core=false' 'ui/src/main.rs'
  check_fn decide_core 'core=false' 'hosts/plugin-clap/rust/src/lib.rs'
  check_fn decide_fantom 'fantom=true' 'devices/roland-fantom0/bundle/oscairn-fantom-boot'
  check_fn decide_fantom 'fantom=true' 'os/scripts/control-request.c'
  check_fn decide_fantom 'fantom=true' '.github/workflows/ci.yml'
  check_fn decide_fantom 'fantom=true' ''
  check_fn decide_fantom 'fantom=false' 'core/engine/rust/src/graph.rs'
  check_fn decide_fantom 'fantom=false' 'hosts/common/profiles/fantom-07.json'
  check_fn decide_windows 'windows=true' 'core/engine/rust/src/graph.rs'
  check_fn decide_windows 'windows=false' 'ui/src/main.rs'
  check_fn decide_windows 'windows=false' 'os/fantom/go.sh'
  check_fn decide_windows 'windows=false' 'hosts/fantom/panel.rs'
  check_fn decide_https_macos 'https_macos=true' 'core/control/rust/src/files/web.rs'
  check_fn decide_https_macos 'https_macos=true' 'core/Cargo.lock'
  check_fn decide_https_macos 'https_macos=false' 'ui/src/main.rs'
  check_fn decide_https_macos 'https_macos=false' 'core/engine/rust/src/graph.rs'
  check() { check_fn decide "build=$1" "$2"; }
  check false 'docs/releasing.md'
  check false 'README.md
.trail/cache/x.md
notes/plans/a.txt
docs/images/desktop/home.png'
  check true 'ui/src/main.rs'
  check true 'docs/profile.schema.json'
  check true 'docs/releasing.md
core/engine/rust/src/graph.rs'
  check true '.github/workflows/ci.yml'
  check true 'tools/ci-skippable.sh'
  check true ''
  echo "ci-skippable: ok"
  exit 0
fi
decide
