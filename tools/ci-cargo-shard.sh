#!/bin/sh
# Run one slice of a cargo test binary's tests, and first check that the slices are exactly the whole list.
# usage: tools/ci-cargo-shard.sh SHARDS SHARD [cargo test arguments...]   (SHARD counts from 0; run in the crate)
# The tests, sorted by name, are dealt out round-robin: shard k runs lines k+1, k+1+SHARDS, ... of the list
# (`cargo test -- --list`), each by exact name. The check counts every shard's tests and fails unless they add
# up to the whole list, so a test is in exactly one shard.
set -eu
shards=$1 shard=$2
shift 2

cargo test "$@" -- --list 2> /dev/null | sed -n 's/: test$//p' | sort > shards-all.txt
total=$(wc -l < shards-all.txt | tr -d ' ')
[ "$total" -gt 0 ] || { echo "no tests listed" >&2; exit 1; }
k=0 sum=0
while [ "$k" -lt "$shards" ]; do
  n=$(awk -v n="$shards" -v k="$k" 'NR % n == (k + 1) % n' shards-all.txt | wc -l | tr -d ' ')
  [ "$n" -gt 0 ] || { echo "shard $k has no tests" >&2; exit 1; }
  sum=$((sum + n))
  k=$((k + 1))
done
[ "$sum" -eq "$total" ] || { echo "the $shards shards hold $sum tests of $total" >&2; exit 1; }
echo "shard check: $total tests, each in exactly one of $shards shards"

awk -v n="$shards" -v k="$shard" 'NR % n == (k + 1) % n' shards-all.txt > shards-own.txt
echo "shard $shard: $(wc -l < shards-own.txt | tr -d ' ') tests"
# one --exact name per test, the names given to the test binary as arguments
exec xargs cargo test "$@" -- --exact < shards-own.txt
