# Dockerfile — Aria Code 本地实例
# 用于 docker compose -f deploy/compose.yaml up aria-local

# The Feishu relay is a Go binary; Cloud Run runs aria-relay when it sets
# PORT (scripts/container-entrypoint.sh), while local containers use aria-native.
FROM golang:1.27.3-bookworm AS go-binaries
WORKDIR /src/relay
COPY go/relay/go.mod go/relay/go.sum ./
RUN go mod download
COPY go/relay/*.go ./
RUN CGO_ENABLED=0 go build -trimpath -ldflags="-s -w" -o /aria-relay .

FROM rust:1-bookworm AS native-cli
WORKDIR /src/rust
COPY rust/Cargo.toml rust/Cargo.lock ./
COPY rust/cli ./cli
COPY rust/core ./core
COPY rust/protocol ./protocol
COPY rust/session ./session
COPY rust/graph ./graph
COPY rust/physical ./physical
COPY rust/quant ./quant
# aria-native build.rs resolves the shared product version from the repo root.
COPY src/aria_code/_version.py /src/src/aria_code/_version.py
RUN cargo build --release --locked -p aria-native --bin aria \
    && cp target/release/aria /aria

FROM python:3.11-slim

WORKDIR /aria

# System deps for PDF/Excel parsing
RUN apt-get update && apt-get install -y --no-install-recommends \
    curl git build-essential \
    && rm -rf /var/lib/apt/lists/*

COPY requirements.txt .
RUN pip install --no-cache-dir -r requirements.txt websockets fastapi "uvicorn[standard]"
COPY --from=go-binaries /aria-relay /usr/local/bin/aria-relay
COPY --from=native-cli /aria /usr/local/bin/aria
RUN ln -sf /usr/local/bin/aria /usr/local/bin/aria-native

COPY . .
# Installs the console scripts (aria-code, aria-code-mcp) and puts aria_code on
# the path, which every service module now imports from.
RUN pip install --no-cache-dir --no-deps -e .

# Config volume mount point
RUN mkdir -p /root/.aria

ENV PYTHONUNBUFFERED=1

EXPOSE 8080

# The managed Cloud Run trigger builds this root Dockerfile. Cloud Run sets
# PORT; local CLI containers keep the original aria-code command.
CMD ["sh", "scripts/container-entrypoint.sh"]
