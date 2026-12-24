#!/bin/sh
# Tests os/build.sh's mounts, with a docker that only writes down what it was asked: from a git worktree the main
# checkout's .git is mounted too, read only at its own path (the worktree's .git is a file pointing into it, so
# without it git in the container finds no repository and the build has no sources); from a plain checkout it is not.
#   test_build_worktree.sh OS-FOLDER
set -eu
os=$(cd "$1" && pwd)
tmp=$(cd "$(mktemp -d)" && pwd -P)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/bin" "$tmp/main" && cd "$tmp/main"
printf '#!/bin/sh\necho "$*" >> "$DOCKER_CALLS"\n' > "$tmp/bin/docker" && chmod +x "$tmp/bin/docker"
git init -q . && mkdir os && cp "$os/build.sh" os/ && git add os
git -c user.name=t -c user.email=t@example.invalid commit -q -m first
git worktree add -q -b tree "$tmp/tree with space"
failed=0
check() { if eval "$2"; then echo "ok: $1"; else echo "FAIL: $1"; failed=1; fi; }
calls() { DOCKER_CALLS=$tmp/calls; export DOCKER_CALLS; rm -f "$DOCKER_CALLS"; PATH="$tmp/bin:$PATH" sh "$1/os/build.sh" cve > /dev/null; grep '^run ' "$DOCKER_CALLS"; }

out=$(calls "$tmp/tree with space")
check "a worktree: the main checkout's .git is mounted read only at its own path" "echo \"\$out\" | grep -q -e '-v $tmp/main/.git:$tmp/main/.git:ro '"
check "and the worktree is still the source" "echo \"\$out\" | grep -q -e '-v $tmp/tree with space:/src:ro '"
out=$(calls "$tmp/main")
check "a plain checkout: only the checkout is mounted" "echo \"\$out\" | grep -q -e '-v $tmp/main:/src:ro ' && ! echo \"\$out\" | grep -q '\\.git'"
[ $failed = 0 ] && echo PASS || { echo FAIL; exit 1; }
