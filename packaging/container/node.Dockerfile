# syntax=docker/dockerfile:1
# Split role: a node agent that supervises game servers for a remote control plane.
# Built from a release archive, not from source. Pass the archive name and the
# directory that holds it and its .sha256 file as the "dist" build context:
#
#   docker build -f packaging/container/node.Dockerfile \
#     --build-context dist=target/dist \
#     --build-arg ARCHIVE=atoll-<version>-x86_64-unknown-linux-gnu.tar.gz \
#     -t atoll-node packaging/container
#
# Use the aarch64 archive for linux/arm64 images.
# Supply ATOLL_NODE_TOKEN (and ATOLL_ENROLLMENT_TOKEN until activation) and
# mount node.toml into /var/lib/atoll/node. Publish the node's registered port
# range for its game servers.
ARG BASE=gcr.io/distroless/cc-debian12:nonroot

FROM debian:12-slim AS unpack
ARG ARCHIVE
COPY --from=dist ${ARCHIVE} ${ARCHIVE}.sha256 /tmp/
RUN cd /tmp \
    && sha256sum -c "${ARCHIVE}.sha256" \
    && mkdir -p /out/bin /out/doc \
    && install -d -m 0700 /out/data/node \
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
EXPOSE 25566
ENTRYPOINT ["/usr/local/bin/atoll"]
CMD ["node", "run", "--control", "https://control:8443", "--data-dir", "/var/lib/atoll/node"]
