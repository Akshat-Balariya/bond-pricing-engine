FROM rust:1.100.1-slim-bookworm AS build
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY benches ./benches
COPY data ./data
COPY tests ./tests
RUN cargo build --release --locked

FROM debian:bookworm-slim
COPY --from=build /app/target/release/bond-engine /usr/local/bin/bond-engine
COPY data /data
CMD ["bond-engine", "demo"]
