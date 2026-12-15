# ADEL node, pool and faucet. Built on a machine with RAM to spare, then shipped to the VPS
# (see scripts/deploy_vps.sh); the VPS never compiles.
FROM rust:1-bookworm AS build
# The repo pins a toolchain with a Windows target; the image's own stable is enough.
ENV RUSTUP_TOOLCHAIN=stable
RUN apt-get update \
 && apt-get install -y --no-install-recommends cmake clang libclang-dev pkg-config build-essential \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY . .
RUN cargo build --release -p adel-node -p adel-pool -p adel-faucet \
 && mkdir /out && cp target/release/adel target/release/adel-pool target/release/adel-faucet /out/

FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates libstdc++6 curl tini \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --home /data --shell /usr/sbin/nologin adel \
 && mkdir -p /data/pool /data/faucet && chown -R adel /data
COPY --from=build /out/ /usr/local/bin/
USER adel
WORKDIR /data
VOLUME /data
ENTRYPOINT ["/usr/bin/tini", "--"]
CMD ["adel", "--help"]
