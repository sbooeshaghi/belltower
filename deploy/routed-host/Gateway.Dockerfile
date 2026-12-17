# Bundle the existing gateway for hosts without Docker or a system Python.
FROM python:3.12-alpine AS build
RUN apk add --no-cache openssl ca-certificates
COPY deploy/reference-host/requirements.txt /tmp/requirements.txt
RUN mkdir -p /out/gateway-lib/bin /out/gateway-lib/lib /out/gateway-lib/etc && \
    cp -L /usr/local/bin/python3 /out/gateway-lib/bin/python && \
    cp /usr/bin/openssl /out/gateway-lib/bin/openssl.bin && \
    cp -a /usr/local/lib/python3.12 /out/gateway-lib/lib/ && \
    rm -rf /out/gateway-lib/lib/python3.12/site-packages /out/gateway-lib/lib/python3.12/ensurepip && \
    python -m pip install --no-cache-dir --no-compile --target /out/gateway-lib/lib/python3.12/site-packages -r /tmp/requirements.txt && \
    cp -L /lib/*.so* /out/gateway-lib/lib/ && cp -L /usr/lib/*.so* /out/gateway-lib/lib/ && \
    cp -L /usr/local/lib/libpython3.12.so.1.0 /out/gateway-lib/lib/ && \
    cp /etc/ssl/openssl.cnf /etc/ssl/certs/ca-certificates.crt /out/gateway-lib/etc/ && \
    find /out/gateway-lib -name __pycache__ -type d -prune -exec rm -rf '{}' +
COPY deploy/reference-host/gateway.py deploy/reference-host/identity.py deploy/reference-host/site_config.py deploy/reference-host/store.py deploy/reference-host/workers.py deploy/reference-host/workspace_network.py /out/gateway-lib/app/deploy/reference-host/
COPY deploy/routed-host/host.py deploy/routed-host/relay.py deploy/routed-host/enrollment.py deploy/routed-host/headless.py deploy/routed-host/desktop_host.py deploy/routed-host/linux_workers.py deploy/routed-host/linux_service.py /out/gateway-lib/app/deploy/routed-host/
COPY crates/bt-session/src/store/host_views.sql /out/gateway-lib/app/crates/bt-session/src/store/host_views.sql
COPY crates/bt-web/src/workspace /out/gateway-lib/app/crates/bt-web/src/workspace
COPY crates/bt-recorder/src/web /out/gateway-lib/app/crates/bt-recorder/src/web
COPY data /out/gateway-lib/app/data
COPY deploy/routed-host/gateway-launch /out/gateway
COPY deploy/routed-host/gateway-openssl /out/gateway-lib/bin/openssl
FROM scratch
COPY --from=build /out /
