# Build stage.
# Pinned to bookworm so the builder's glibc matches the runtime's. An
# unpinned rust:1-slim tracks a newer Debian, producing a binary that
# links GLIBC_2.38 and then fails to start on bookworm.
FROM rust:1-slim-bookworm AS builder

WORKDIR /build

# Cache dependencies separately from source so a source change does not
# rebuild the whole dependency tree.
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
COPY migrations/ migrations/

RUN cargo build --release --bin roi

# Runtime stage.
FROM debian:bookworm-slim

# ca-certificates is required: every adapter talks HTTPS to a public API.
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/*

# Run unprivileged. Collection needs no elevated access.
RUN useradd --create-home --shell /bin/false roi
USER roi
WORKDIR /home/roi

COPY --from=builder /build/target/release/roi /usr/local/bin/roi
COPY --chown=roi:roi roi.example.toml ./roi.toml

# The database lives here so it can be mounted as a volume. The directory
# is created owned by the roi user, so an anonymous volume inherits that
# ownership. A bind mount from the host keeps the host's ownership, so
# mounting one requires --user $(id -u):$(id -g).
RUN mkdir -p /home/roi/data
VOLUME ["/home/roi/data"]

ENTRYPOINT ["roi"]
CMD ["--help"]
