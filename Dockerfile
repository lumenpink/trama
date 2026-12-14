FROM rust:1-bookworm AS builder

WORKDIR /src
COPY . .

RUN cargo build --release --bin trama-identity --bin trama-server

FROM debian:bookworm-slim

RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates curl && \
    rm -rf /var/lib/apt/lists/* && \
    useradd -m -u 1000 -s /usr/sbin/nologin trama && \
    mkdir -p /data /cache && \
    chown -R 1000:1000 /data /cache

COPY --from=builder /src/target/release/trama-identity /usr/local/bin/trama-identity
COPY --from=builder /src/target/release/trama-server /usr/local/bin/trama-server

USER 1000:1000
WORKDIR /data
EXPOSE 3000

ENTRYPOINT ["/usr/local/bin/trama-server"]
