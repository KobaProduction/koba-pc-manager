#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

set --
case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*) set -- +1.95.0-x86_64-pc-windows-msvc ;;
esac

cargo "$@" fmt --all -- --check
cargo "$@" clippy --locked --workspace --all-targets -- -D warnings
cargo "$@" test --locked --workspace
cargo "$@" build --locked --workspace
python tests/git_version_tests.py
python tests/test_home_assistant_client.py
