FROM rust:1.93-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY data ./data
RUN cargo build --locked --release --bin bt-workspace

FROM python:3.12-slim-bookworm
COPY --from=build /src/target/release/bt-workspace /usr/local/bin/bt-workspace
RUN apt-get update && apt-get install -y --no-install-recommends \
        bash ca-certificates curl wget git fd-find ripgrep jq file less procps zip unzip xz-utils zstd poppler-utils \
        build-essential cmake pkg-config rustc cargo \
    && ln -s /usr/bin/fdfind /usr/local/bin/fd \
    && printf '%s\n' 'export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"' > /etc/profile.d/belltower-tools.sh \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home scientist && install -d -o scientist -g scientist /workspace
COPY --chown=scientist:scientist data/skills/ /workspace/.belltower/skills/
ENV HOME=/workspace
ENV PATH="/workspace/.local/bin:/workspace/.cargo/bin:${PATH}"
USER scientist
WORKDIR /workspace
CMD ["sleep", "infinity"]
