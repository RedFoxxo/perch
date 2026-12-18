# perch in a container: a static Rust build on Alpine. Directories such as Glama
# build this image, start it and read tools/list, which needs no desktop. perch
# itself is for a desktop session: install it there (README, Install).
FROM rust:1-alpine AS build
# aws-lc builds C and assembly: a C compiler (build-base) and musl-dev.
RUN apk add --no-cache musl-dev build-base
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked

FROM alpine:3
# rustls checks GitHub's certificate against the system's CA store when perch downloads its desktop program.
RUN apk add --no-cache ca-certificates
COPY --from=build /src/target/release/perch /usr/local/bin/perch
ENV PERCH_HOME=/tmp/perch
USER nobody
ENTRYPOINT ["perch"]
