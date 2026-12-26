# Tenderdash's image for its end-to-end tests, with the engine in place of Tenderdash in some nodes.
FROM tenderdash/e2e-node:tenderdash
RUN mv /usr/bin/entrypoint /usr/bin/tenderdash-entrypoint \
  && mv /usr/bin/entrypoint-builtin /usr/bin/tenderdash-entrypoint-builtin
# The image has another C library than the engine.
COPY libraries /opt/engine
COPY platform-consensus /usr/bin/platform-consensus
COPY entrypoint /usr/bin/entrypoint
COPY entrypoint /usr/bin/entrypoint-builtin
ARG ENGINE_NODES=.*
RUN echo "$ENGINE_NODES" > /etc/engine-nodes && chmod +x /usr/bin/entrypoint*
