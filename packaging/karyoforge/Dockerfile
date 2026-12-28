FROM rust:1.100.0-slim-trixie@sha256:24516ae4487ab804e3db145c93f7240e58e225587ab9b7c62ea31a218727bf67 AS base
RUN apt-get update -qq && apt-get install -y --no-install-recommends \
    git build-essential cmake pkg-config perl python3 clang lld \
    libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libvulkan-dev \
    libx11-xcb-dev libxcb1-dev libfontconfig-dev libfreetype-dev \
    xvfb xauth libgl1-mesa-dri mesa-vulkan-drivers fonts-dejavu-core
ENV CARGO_HOME=/work/cargo CARGO_TARGET_DIR=/work/target CARGO_BUILD_JOBS=10 \
    CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 CARGO_PROFILE_RELEASE_LTO=off \
    CARGO_NET_RETRY=5 CARGO_HTTP_TIMEOUT=150 CARGO_HTTP_MULTIPLEXING=false
WORKDIR /work/src

# Checks only: SDK tests need Python and Node. Server archive tests use curl with a local file URL.
FROM base AS test
RUN apt-get update -qq && apt-get install -y --no-install-recommends python3-venv nodejs curl

# The last stage is the default, so packages never come from the image with the test tools.
FROM base AS build