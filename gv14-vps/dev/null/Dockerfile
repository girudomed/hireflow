# ── 1. Tailwind: собираем только используемые классы (без CDN) ──
FROM node:22-slim AS css
WORKDIR /w
RUN npm install --no-audit --no-fund tailwindcss@3.4.17
COPY tailwind.config.js ./
COPY templates ./templates
COPY src ./src
COPY static ./static
RUN npx tailwindcss -c tailwind.config.js -i static/tailwind.in.css -o static/tailwind.css --minify

# ── 2. Rust ──
FROM rust:1-slim-bookworm AS build
# на общем сервере ограничиваем параллелизм сборки: docker compose build --build-arg CARGO_BUILD_JOBS=2
ARG CARGO_BUILD_JOBS
WORKDIR /app
COPY Cargo.toml Cargo.lock* ./
RUN mkdir src && echo "fn main(){}" > src/main.rs && cargo build --release && rm -rf src
COPY migrations ./migrations
COPY templates ./templates
COPY static/sw.js ./static/sw.js
COPY src ./src
RUN touch src/main.rs && cargo build --release

# ── 3. Рантайм ──
FROM debian:bookworm-slim
RUN useradd -m app && mkdir -p /data/uploads && chown app /data/uploads
WORKDIR /app
COPY --from=build /app/target/release/hireflow /app/hireflow
COPY static ./static
COPY --from=css /w/static/tailwind.css ./static/tailwind.css
USER app
ENV BIND=0.0.0.0:8080 UPLOAD_DIR=/data/uploads
EXPOSE 8080
HEALTHCHECK --interval=15s --timeout=5s --start-period=20s --retries=3 CMD ["/app/hireflow", "healthcheck"]
CMD ["/app/hireflow"]
