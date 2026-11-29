FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock* ./
COPY src ./src
COPY static ./static
RUN cargo build --release

FROM alpine:3
COPY --from=build /src/target/release/glassshare-server /usr/local/bin/glassshare-server
ENV PORT=8080
EXPOSE 8080
CMD ["glassshare-server"]
