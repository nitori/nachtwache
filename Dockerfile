FROM rust:1-slim-trixie AS chef
RUN cargo install cargo-chef --locked
WORKDIR /build

FROM chef AS planner
COPY Cargo.toml Cargo.lock ./
COPY src/ src/
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
# Dependencies first so this layer survives source changes.
COPY --from=planner /build/recipe.json recipe.json
RUN cargo chef cook --release --locked --recipe-path recipe.json
COPY Cargo.toml Cargo.lock ./
COPY src/ src/
# Embedded into the binary at build time and applied on start.
COPY migrations/ migrations/
RUN cargo build --release --locked


FROM debian:trixie-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
RUN useradd --uid 1000 --create-home nachtwache
WORKDIR /app
COPY --from=builder /build/target/release/nachtwache /usr/local/bin/nachtwache
RUN mkdir -p /app/var && chown nachtwache:nachtwache /app/var
# The executable bit is set here, as git checkouts on Windows may lose it.
COPY --chmod=0755 docker-entrypoint.sh /usr/local/bin/docker-entrypoint

ENV NACHTWACHE_VAR_DIR=/app/var \
    PORT=8000

# Starts as root only to make the data directory writable for `nachtwache`,
# then runs everything as that user.
ENTRYPOINT ["docker-entrypoint"]
VOLUME /app/var
EXPOSE 8000
CMD ["nachtwache"]
