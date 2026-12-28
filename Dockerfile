FROM node:26-alpine AS web
WORKDIR /src/web
RUN npm install -g pnpm@12
COPY web/package.json web/pnpm-lock.yaml ./
RUN pnpm install --frozen-lockfile
COPY web/ ./
RUN pnpm build

FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev gcc g++ make cmake perl linux-headers
WORKDIR /src
COPY Cargo.toml Cargo.lock build.rs ./
COPY src ./src
COPY --from=web /src/web/dist ./web/dist
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target \
    cargo build --release --locked && cp target/release/porterr /porterr

FROM alpine:3
RUN mkdir /data && chown 1000:1000 /data
COPY --from=build /porterr /usr/local/bin/porterr
USER 1000:1000
EXPOSE 8080
ENTRYPOINT ["porterr"]
CMD ["serve"]
