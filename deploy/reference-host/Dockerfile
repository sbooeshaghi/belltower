FROM rust:1.93-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY data ./data
ARG CARGO_BUILD_JOBS=2
RUN cargo build --locked --release --jobs "$CARGO_BUILD_JOBS" --bin bt-server --bin bt-record --bin belltower

FROM docker:29-cli AS cli
FROM python:3.12-slim-bookworm
WORKDIR /opt/belltower
RUN apt-get update && apt-get install -y --no-install-recommends openssl && rm -rf /var/lib/apt/lists/*
COPY deploy/reference-host/requirements.txt /tmp/bt-requirements.txt
RUN python -m pip install --no-cache-dir -r /tmp/bt-requirements.txt
COPY --from=cli /usr/local/bin/docker /usr/local/bin/docker
COPY --from=build /src/target/release/bt-server /src/target/release/bt-record /src/target/release/belltower /usr/local/bin/
COPY data ./data
COPY crates/bt-session/src/store/host_views.sql ./crates/bt-session/src/store/host_views.sql
COPY crates/bt-web/src/workspace ./crates/bt-web/src/workspace
COPY crates/bt-recorder/src/web ./crates/bt-recorder/src/web
COPY deploy/reference-host/gateway.py deploy/reference-host/identity.py deploy/reference-host/site_config.py deploy/reference-host/store.py deploy/reference-host/workers.py deploy/reference-host/workspace_network.py ./deploy/reference-host/
COPY deploy/routed-host/host.py deploy/routed-host/desktop_host.py deploy/routed-host/device.py deploy/routed-host/headless.py deploy/routed-host/enrollment.py deploy/routed-host/relay.py ./deploy/routed-host/
COPY deploy/reference-host/container-entrypoint /usr/local/bin/bt-host-serve
ENV BT_HOST_STATE=/state BT_GATEWAY_BIND=0.0.0.0 BT_SERVER_BIN=/usr/local/bin/bt-server \
    BELLTOWER_CONFIG_DIR=/state/provider BELLTOWER_AUTH_STORE=file DOCKER_HOST=unix:///run/site-engine.sock \
    PYTHONDONTWRITEBYTECODE=1 PYTHONUNBUFFERED=1
CMD ["bt-host-serve"]
