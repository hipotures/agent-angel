FROM docker.io/library/rust:bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN cargo build --locked --release -p angel-hub
FROM docker.io/library/debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/* && useradd --system --uid 10001 angel && install -d -o angel /data
COPY --from=build /src/target/release/angel-hub /usr/local/bin/
USER angel
EXPOSE 8080
ENTRYPOINT ["angel-hub"]
