# Tin Can hosting node. Build from the repository root:
#   docker build -f crates/tincan-node/Dockerfile -t tincan-node .
# or use compose.yaml at the root: docker compose up -d
# See docs/node.md.

FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p tincan-node \
 && cp target/release/tincan-node /usr/local/bin/tincan-node

FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin tincan \
 && mkdir -p /data && chown tincan /data
COPY --from=build /usr/local/bin/tincan-node /usr/local/bin/tincan-node
USER tincan
ENV TINCAN_DATA=/data
VOLUME /data
# Forward this UDP port for direct connections (optional: without it members still reach the
# node through hole punching or the relays).
EXPOSE 11204/udp
HEALTHCHECK --interval=60s --timeout=5s --start-period=60s --retries=3 CMD ["tincan-node", "health"]
# SIGTERM hands hosting to a member before the node exits.
STOPSIGNAL SIGTERM
ENTRYPOINT ["tincan-node"]
CMD ["run"]
