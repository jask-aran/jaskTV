#!/usr/bin/env bash
. "$(dirname "$(readlink -f "$0")")/env.sh"
timeout 57 bash $ROOT/tools/dev/vpsall.sh 2>&1 | grep -E "^==|^error|^exit|test result|FAILED|panicked" -A8 | head -${1:-90}
