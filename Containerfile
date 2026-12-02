# The apinata CLI on an empty base: one static musl binary, a CA bundle made from the
# webpki roots, and the account files of distroless's nonroot user (65532). There is no
# RUN step, so every arch builds without emulation. scripts/container.sh writes the context.

# gcr.io/distroless/static-debian13:nonroot
FROM gcr.io/distroless/static-debian13:nonroot@sha256:8ce6dd87e9823c5b48dcfb2c8604714ccb351ce59607327bcc4957448da279b5 AS accounts

FROM scratch
ARG TARGETARCH
ARG VERSION
ARG REVISION
ARG CREATED
COPY --from=accounts /etc/passwd /etc/group /etc/
# /tmp and /home/apinata are mode 1777, so `--user $(id -u)` can write both.
COPY rootfs/ /
COPY bin/${TARGETARCH}/apinata /usr/local/bin/apinata
LABEL org.opencontainers.image.title="apinata" \
      org.opencontainers.image.description="Command line API client: runs request collections and their tests" \
      org.opencontainers.image.version="${VERSION}" \
      org.opencontainers.image.revision="${REVISION}" \
      org.opencontainers.image.created="${CREATED}" \
      org.opencontainers.image.source="https://github.com/PhongGuy/apinata" \
      org.opencontainers.image.licenses="MIT OR Apache-2.0"
ENV PATH=/usr/local/bin HOME=/home/apinata
WORKDIR /work
USER 65532:65532
ENTRYPOINT ["apinata"]
