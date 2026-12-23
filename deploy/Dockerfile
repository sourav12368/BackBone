FROM node:24-bookworm-slim AS css
WORKDIR /src
COPY package*.json ./
RUN npm ci
COPY crates crates
RUN npm run build:css && test -s crates/web/assets/dist/app.css

FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY .sqlx .sqlx
COPY migrations migrations
COPY crates crates
COPY brand/default brand/default
RUN cargo build --locked --release -p backbone

FROM debian:bookworm-slim
WORKDIR /srv
COPY crates/worker/LICENSE-webpki-roots /usr/share/doc/backbone/LICENSE-webpki-roots
COPY brand/vendor.toml brand/vendor.toml
COPY brand/default brand/default
COPY --from=css /src/crates/web/assets/dist/app.css assets/app.css
COPY --from=build /src/target/release/backbone /usr/local/bin/
USER 65532:65532
EXPOSE 8080
ENTRYPOINT ["backbone"]
