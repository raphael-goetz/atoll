# syntax=docker/dockerfile:1
# Split role: the standalone Java proxy with limbo.
# Built from a release archive, not from source. Pass the archive name and the
# directory that holds it and its .sha256 file as the "dist" build context:
#
#   docker build -f packaging/container/proxy.Dockerfile \
#     --build-context dist=target/dist \
#     --build-arg ARCHIVE=atoll-<version>-x86_64-unknown-linux-gnu.tar.gz \
#     -t atoll-proxy packaging/container
#
# Use the aarch64 archive for linux/arm64 images.
# Mount the proxy configuration at /etc/atoll/proxy.toml. Relative paths in it
# resolve from /var/lib/atoll/proxy.
ARG BASE=gcr.io/distroless/cc-debian12:nonroot

FROM debian:12-slim AS unpack
ARG ARCHIVE
COPY --from=dist ${ARCHIVE} ${ARCHIVE}.sha256 /tmp/
RUN cd /tmp \
    && sha256sum -c "${ARCHIVE}.sha256" \
    && mkdir -p /out/bin /out/doc /out/data/proxy \
    && tar -xzf "${ARCHIVE}" -C /tmp \
    && cp /tmp/atoll-*/atoll-proxy /out/bin/ \
    && cp -R /tmp/atoll-*/COPYING /tmp/atoll-*/SOURCE.md /tmp/atoll-*/PATCHES.md \
        /tmp/atoll-*/manifest.json /tmp/atoll-*/licenses /out/doc/

FROM ${BASE}
COPY --from=unpack /out/bin/atoll-proxy /usr/local/bin/atoll-proxy
COPY --from=unpack /out/doc /usr/share/doc/atoll
COPY --from=unpack --chown=65532:65532 /out/data /var/lib/atoll
USER 65532:65532
WORKDIR /var/lib/atoll/proxy
VOLUME ["/var/lib/atoll"]
EXPOSE 25565
ENTRYPOINT ["/usr/local/bin/atoll-proxy"]
CMD ["--config", "/etc/atoll/proxy.toml"]
