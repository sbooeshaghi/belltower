FROM rust:1.93-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY data ./data
RUN cargo build --locked --release --bin bt-workspace

FROM python:3.12-slim-bookworm
COPY --from=build /src/target/release/bt-workspace /usr/local/bin/bt-workspace
RUN useradd --create-home scientist && install -d -o scientist -g scientist /workspace
USER scientist
WORKDIR /workspace
CMD ["sleep", "infinity"]
