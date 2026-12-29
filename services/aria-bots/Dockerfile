# services/aria-bots — the chat bots as their own image, with the Rust engine.
#
#   docker build -f services/aria-bots/Dockerfile -t aria-bots .
#   docker run --env-file ~/.aria/.env -v aria-bots:/home/aria/.aria aria-bots
#
# Built from the repository root: the image carries aria-native (Rust),
# which answers chat turns, beside the bots. The relay client connects out to
# the Go relay (deploy/Dockerfile.relay) and needs no inbound port.

# Saved session conversion and the bot engine are built from the Rust workspace.
FROM rust:1-bookworm AS native-engine
WORKDIR /src/rust
COPY aria-rs/Cargo.toml aria-rs/Cargo.lock ./
COPY aria-rs/cli ./cli
COPY aria-rs/core ./core
COPY aria-rs/protocol ./protocol
COPY aria-rs/session ./session
COPY aria-rs/graph ./graph
COPY aria-rs/physical ./physical
COPY aria-rs/quant ./quant
# aria-native build.rs resolves the shared product version from the repo root.
COPY src/aria_code/_version.py /src/src/aria_code/_version.py
RUN cargo build --release --locked -p aria-native -p aria-session --bin aria --bin aria-session-history \
    && cp target/release/aria /aria \
    && cp target/release/aria-session-history /aria-session-history

FROM python:3.12-slim
ENV PYTHONDONTWRITEBYTECODE=1 PYTHONUNBUFFERED=1
WORKDIR /app
COPY services/aria-bots/pyproject.toml services/aria-bots/README.md ./
COPY services/aria-bots/src ./src
RUN pip install --no-cache-dir ".[files]" \
 && useradd --create-home --uid 10001 aria
COPY --from=native-engine /aria /usr/local/bin/aria
RUN ln -sf /usr/local/bin/aria /usr/local/bin/aria-native
COPY --from=native-engine /aria-session-history /usr/local/bin/aria-session-history
USER aria
ENTRYPOINT ["aria-relay-client"]
