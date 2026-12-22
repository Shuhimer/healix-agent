# The daemon as a container. Build from a directory that holds the executable
# for Linux (from the release archive, or `target/x86_64-unknown-linux-musl/release/healix`):
#
#   docker build -t healix -f examples/container/Dockerfile DIRECTORY
FROM ubuntu:24.04

# The daemon runs programs for its sessions. Add the tools your work needs.
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl git openssh-client tini \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --uid 10001 --create-home healix \
 && install -d -o 10001 -g 10001 /data /workspace

COPY healix /usr/local/bin/healix

USER 10001:10001
WORKDIR /workspace
# Database, logs and configuration. Mount a volume here to keep them.
ENV HEALIX_HOME=/data LANG=C.UTF-8

# tini adopts processes that outlive their parent and passes signals on.
ENTRYPOINT ["tini", "--", "healix"]
CMD ["daemon", "run", "--foreground"]
