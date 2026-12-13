#!/usr/bin/env bash
# The session images: says one's name, builds it, and runs its adapter's tests.
#
#   sandbox/session-image.sh name [ADAPTER]    the image's name for the files as they are now
#   sandbox/session-image.sh build [ADAPTER]   builds it if it is not there, then says its name
#   sandbox/session-image.sh test [ADAPTER]    compiles the adapter and runs its own tests,
#                                              in a container, and prints what they said
#
# ADAPTER is the name of a folder under adapters/ that holds an adapter:
# today `claude` or `ai-sdk`. Each adapter has a session image of its own,
# and one recipe builds them all. Without ADAPTER, the Claude adapter's is
# meant.
#
# The name ends in a hash of the files the image is built from. An image
# built from older files has another name, so it is never used by mistake:
# the tests ask this script for the name and refuse to run without the image.
#
# Nothing is installed on this machine. The adapter's packages, the
# compiler among them, are fetched and used inside the build's containers.
# Before anything is fetched, the adapter's lock file is read here
# (tools/adapter-lock.mjs, which needs `node`): nothing is built or tested
# from a lock file that is not the one the owner agreed to
# (docs/dependencies.md).
#
# A build leaves two things in Podman's store: the image, and the base
# image it starts from. A later build under another name leaves the older
# image where it is: `podman images localhost/platform-session` lists them,
# and `podman rmi NAME` removes one.
set -euo pipefail
export LC_ALL=C
cd "$(dirname "${BASH_SOURCE[0]}")/.."

usage() {
  echo "usage: sandbox/session-image.sh name|build|test [ADAPTER]" >&2
  exit 2
}

ADAPTER="adapters/${2:-claude}"
if ! [[ "${2:-claude}" =~ ^[a-z][a-z0-9-]*$ ]] || [ ! -f "$ADAPTER/package.json" ]; then
  echo "there is no adapter of that name under adapters/" >&2
  usage
fi
RECIPE=sandbox/image/Dockerfile
# A link among the adapter's sources would be built in and would not be in
# the name's hash, which is made of files.
if [ -n "$(find "$ADAPTER/src" "$ADAPTER/test" -mindepth 1 ! -type d ! -type f -print -quit)" ]; then
  echo "something under $ADAPTER/src or $ADAPTER/test is neither a file nor a folder" >&2
  exit 1
fi
# Every file the image is built from: the recipe, what the recipe copies,
# with every folder below, and the list of what a build leaves out.
mapfile -d '' INPUTS < <(find "$RECIPE" "$ADAPTER/.containerignore" "$ADAPTER/package.json" "$ADAPTER/package-lock.json" \
  "$ADAPTER/tsconfig.json" "$ADAPTER/src" "$ADAPTER/test" -type f -print0 | sort -z)
NAME="localhost/platform-session:$(sha256sum "${INPUTS[@]}" | sha256sum | cut -c1-12)"

# Stops unless the adapter's lock file is the agreed one.
as_agreed() {
  local said
  if ! command -v node >/dev/null 2>&1; then
    echo "node is not installed, so the adapter's lock file cannot be read, and nothing is built from it" >&2
    exit 1
  fi
  if ! said="$(node tools/adapter-lock.mjs "$ADAPTER" 2>&1)"; then
    echo "the adapter's packages are not as agreed, so nothing is built from them:" >&2
    sed 's/^/  /' <<< "$said" >&2
    exit 1
  fi
}

case "${1:-}" in
  name)
    echo "$NAME" ;;
  build)
    as_agreed
    if ! podman image exists "$NAME"; then
      podman build --quiet --tag "$NAME" --file "$RECIPE" "$ADAPTER" >&2
    fi
    echo "$NAME" ;;
  test)
    # A build of the stage that runs the tests, with a new RUN each time, so
    # that they run again. The image this leaves is of no further use, and
    # is removed.
    as_agreed
    MADE="$(mktemp)"
    trap 'rm -f "$MADE"' EXIT
    STATUS=0
    podman build --target adapter-tested --build-arg "RUN=$(date +%s)-$$" --iidfile "$MADE" --file "$RECIPE" "$ADAPTER" 2>&1 || STATUS=$?
    if [ -s "$MADE" ]; then podman rmi "$(cat "$MADE")" >/dev/null 2>&1 || true; fi
    exit "$STATUS" ;;
  *)
    usage ;;
esac
