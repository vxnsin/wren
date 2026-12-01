FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock* ./
COPY src src
COPY web web
COPY docs docs
COPY wren.example.toml ./
RUN cargo build --release && mkdir -p /out/data

FROM scratch
LABEL org.opencontainers.image.source="https://github.com/vxnsin/wren" \
      org.opencontainers.image.description="wren, a small mail server with webmail and an API" \
      org.opencontainers.image.licenses="MIT"
COPY --from=build /src/target/release/wren /wren
COPY --from=build --chown=10001:10001 /out/data /data
USER 10001
WORKDIR /data
ENV WREN_DOCKER=1 \
    WREN_STORAGE=maildir:/data/mail \
    WREN_QUEUE_DIR=/data/queue \
    WREN_SMTP_LISTEN=0.0.0.0:25 \
    WREN_SUBMISSION_LISTEN=0.0.0.0:587 \
    WREN_WEB_LISTEN=0.0.0.0:8025
VOLUME /data
EXPOSE 25 587 465 8025
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s CMD ["/wren", "health"]
ENTRYPOINT ["/wren"]
CMD ["run"]
