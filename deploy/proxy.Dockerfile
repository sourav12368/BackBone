FROM caddy:2.11.9-builder AS build
RUN xcaddy build v2.11.9 --with github.com/mholt/caddy-ratelimit@v0.1.0

FROM python:3.13-alpine AS drill
COPY --from=build /usr/bin/caddy /usr/bin/caddy
USER 65532:65532

FROM caddy:2.11.9-alpine
COPY --from=build /usr/bin/caddy /usr/bin/caddy
RUN chown -R 65532:65532 /config /data
USER 65532:65532
