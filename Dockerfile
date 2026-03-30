# ===========================
# Stage 1: Builder
# ===========================
# Use a modern Rust image that supports recent editions
FROM rust:slim-bookworm AS builder

WORKDIR /usr/src/app

# Install system dependencies required for building (reqwest typically uses OpenSSL)
RUN apt-get update && apt-get install -y \
    pkg-config \
    libssl-dev \
    && rm -rf /var/lib/apt/lists/*

# Copy project files
COPY . .

# Build release binaries
# Build both `server` and `party` bin targets separately
RUN cargo build --release --bin server
RUN cargo build --release --bin party

# ===========================
# Stage 2: Runtime
# ===========================
FROM debian:bookworm-slim

# Install runtime system libraries
RUN apt-get update && apt-get install -y \
    libssl-dev \
    ca-certificates \
    && rm -rf /var/lib/apt/lists/*

# Copy binaries from build stage into system path (avoid volume overwrite)
COPY --from=builder /usr/src/app/target/release/server /usr/local/bin/server
COPY --from=builder /usr/src/app/target/release/party /usr/local/bin/party

# Copy entry script and make it executable
COPY entrypoint.sh /usr/local/bin/entrypoint.sh
RUN chmod +x /usr/local/bin/entrypoint.sh

# Use /data as working directory for generated primes and logs
WORKDIR /data

# Expose server port (as configured in src/bin/server.rs)
EXPOSE 3000

# Set container entrypoint
ENTRYPOINT ["entrypoint.sh"]
