# A session image: what the sandbox of a sealed session is made from.
#
# Node 22, one adapter, compiled, and its harness: the packages that the
# adapter's lock file names, each at one exact version. This one recipe
# builds the image of every adapter. `sandbox/session-image.sh` builds it,
# with the adapter's folder under `adapters/` as the folder the COPY lines
# read from. The base image is named by its digest, so a rebuild cannot
# pick up a different one.
#
# One program in the image is named by the sandbox's two exits, the
# gateway exit (sandbox/agent-door-profile.yaml) and the model exit
# (sandbox/model-door-profile.yaml):
#
#   /usr/local/bin/node
#
# Every npm package and its checksum come from the adapter's lock file, and
# install scripts are switched off. No package there has one. The two
# steps that install are the only ones with a network: the compiler and
# the adapter's tests run without one.

# 1. The adapter, compiled. The compiler stays behind in this stage: only
#    the compiled files go into the image.
FROM docker.io/library/node:22-bookworm-slim@sha256:be979e5523c76fa4d5ca4ebd3099078f220aa47ec39c48ad5b5df9314debd6eb AS adapter-built
WORKDIR /build
COPY package.json package-lock.json ./
RUN npm ci --no-audit --no-fund --ignore-scripts
COPY tsconfig.json ./
COPY src ./src
COPY test ./test
RUN --network=none ./node_modules/.bin/tsc

# 2. The adapter's own tests. The image is built from this stage, so there
#    is no image without them passing. `./check` builds this stage with a
#    new value of RUN each time, which runs the tests again.
FROM adapter-built AS adapter-tested
ARG RUN=when-the-image-was-built
RUN --network=none echo "the adapter's tests, run ${RUN}" && node --test --test-reporter=tap "dist/test/*.test.js"

# 3. The image.
FROM docker.io/library/node:22-bookworm-slim@sha256:be979e5523c76fa4d5ca4ebd3099078f220aa47ec39c48ad5b5df9314debd6eb
WORKDIR /app
COPY package.json package-lock.json ./
RUN npm ci --omit=dev --no-audit --no-fund --ignore-scripts
COPY --from=adapter-tested /build/dist/src ./adapter

# What runs in a sandbox runs as an ordinary user, in a folder of its own.
RUN mkdir -p /workspace && chown node:node /workspace
USER node
WORKDIR /workspace
