FROM rust:1-trixie AS builder
WORKDIR /app

COPY Cargo.toml Cargo.lock ./
COPY src ./src

RUN cargo build --release

FROM debian:trixie-slim

RUN useradd --system --uid 65532 --no-create-home wirect

COPY --from=builder /app/target/release/wirect /usr/local/bin/wirect

USER wirect

ENV HOST=0.0.0.0
ENV PORT=8080

EXPOSE 8080

HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \
    CMD ["wirect", "--healthcheck"]

CMD ["wirect"]
