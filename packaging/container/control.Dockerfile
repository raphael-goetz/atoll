# syntax=docker/dockerfile:1
# Split role: the control plane with the API, Studio and HTTP MCP.
# Built from a release archive, not from source. Pass the archive name and the
# directory that holds it and its .sha256 file as the "dist" build context:
#
#   docker build -f packaging/container/control.Dockerfile \
#     --build-context dist=target/dist \
#     --build-arg ARCHIVE=atoll-<version>-x86_64-unknown-linux-gnu.tar.gz \
#     -t atoll-control packaging/container
#
# Use the aarch64 archive for linux/arm64 images.
# A non-loopback listener requires TLS. Mount the certificate chain and key as
# the tls-cert and tls-key secrets and pass --origin with the public URL.
ARG BASE=gcr.io/distroless/cc-debian12:nonroot

FROM debian:12-slim AS unpack
ARG ARCHIVE
COPY --from=dist ${ARCHIVE} ${ARCHIVE}.sha256 /tmp/
RUN cd /tmp \
    && sha256sum -c "${ARCHIVE}.sha256" \
    && mkdir -p /out/bin /out/doc /out/data/proxy \
    && tar -xzf "${ARCHIVE}" -C /tmp \
    && cp /tmp/atoll-*/atoll /out/bin/ \
    && cp -R /tmp/atoll-*/COPYING /tmp/atoll-*/SOURCE.md /tmp/atoll-*/PATCHES.md \
        /tmp/atoll-*/manifest.json /tmp/atoll-*/licenses /out/doc/

FROM ${BASE}
COPY --from=unpack /out/bin/atoll /usr/local/bin/atoll
COPY --from=unpack /out/doc /usr/share/doc/atoll
COPY --from=unpack --chown=65532:65532 /out/data /var/lib/atoll
USER 65532:65532
WORKDIR /var/lib/atoll
VOLUME ["/var/lib/atoll"]
EXPOSE 8443
ENTRYPOINT ["/usr/local/bin/atoll"]
CMD ["api", "serve", "--data-dir", "/var/lib/atoll/control", "--mcp", "--listen", "0.0.0.0:8443", "--tls-cert", "/run/secrets/tls-cert", "--tls-key", "/run/secrets/tls-key"]
