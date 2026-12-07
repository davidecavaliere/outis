# The relay as CI ships it: the release's own linux-x64 binary, built and
# tested by the release workflow, on the same Ubuntu the release builds on
# (its glibc must be at least the build's). Build context: a
# directory holding `outis-relay`.
FROM ubuntu:24.04
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/*
COPY outis-relay /usr/local/bin/outis-relay
# Keys, the store and owed.json live in the volume, owned by the host's
# outis user (the compose file runs the container as that uid).
WORKDIR /data
ENTRYPOINT ["/usr/local/bin/outis-relay"]
