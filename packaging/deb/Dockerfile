# Builds the wkhtmltopdf .deb package for Debian 13 (trixie).
#
# Run the command from the repository root:
#
#   docker build -f packaging/deb/Dockerfile --output dist .
#
# The .deb file goes to dist/. To use an APT cache, add
# --build-arg APT_PROXY=http://HOST:PORT to the command.

ARG RUST_IMAGE=rust:1.100-slim-trixie

FROM ${RUST_IMAGE} AS build
ARG APT_PROXY
RUN set -eux; \
    if [ -n "${APT_PROXY:-}" ]; then \
        echo "Acquire::http::Proxy \"${APT_PROXY}\";" > /etc/apt/apt.conf.d/01proxy; \
    fi; \
    apt-get update; \
    apt-get install -y --no-install-recommends dpkg-dev; \
    rm -rf /var/lib/apt/lists/* /etc/apt/apt.conf.d/01proxy

WORKDIR /src
COPY . .
# The cache mounts keep the downloaded crates and the build between local runs.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    set -eux; \
    cargo build --release --locked -p wkhtmltopdf-cli; \
    packaging/deb/build-deb.sh debian13 \
        target/release/wkhtmltopdf target/release/wkhtmltoimage /out

FROM scratch AS deb
COPY --from=build /out/ /
