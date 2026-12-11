ARG HOST_IMAGE
FROM ${HOST_IMAGE}

# The packaging test runs an OpenSci router alongside the packaged workspace host.
COPY reference-host/requirements.txt deploy/reference-host/requirements.txt
COPY routed-host/requirements.txt deploy/routed-host/requirements.txt
RUN python -m pip install --no-cache-dir -r deploy/routed-host/requirements.txt
