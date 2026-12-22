# Stage 1: Build React + Tailwind Admin UI (single-file bundle)
FROM node:22-alpine AS web
WORKDIR /web
RUN corepack enable && corepack prepare pnpm@10.14.0 --activate
COPY admin/package.json admin/pnpm-lock.yaml ./
RUN pnpm install --frozen-lockfile
COPY admin/ ./
RUN pnpm build

# Stage 2: Build Rust backend (release) with embedded Admin UI and SQL migrations
FROM rust:bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src && printf 'fn main() {}\n' > src/main.rs \
    && RUSTFLAGS="-A warnings" cargo build --release --locked \
    && rm -rf src
COPY src ./src
COPY migrations ./migrations
COPY --from=web /web/dist ./admin/dist
RUN touch src/main.rs && cargo build --release --locked

# Stage 3: Minimal runtime image
FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates tzdata ffmpeg \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=builder /src/target/release/quark-to-jellyfin /app/quark-to-jellyfin
RUN mkdir -p /app/data

ENV QTJ_HOST=0.0.0.0 \
    QTJ_PORT=8096 \
    QTJ_DATA_DIR=/app/data \
    TZ=Asia/Shanghai

EXPOSE 8096
VOLUME ["/app/data"]
CMD ["/app/quark-to-jellyfin"]
