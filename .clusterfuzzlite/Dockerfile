FROM gcr.io/oss-fuzz-base/base-builder-rust@sha256:b88dc4e013749c3b0470b3bce850e3b5ad73c196696461c980c067e1b9a2a6d0
ENV RUSTUP_TOOLCHAIN=nightly-2025-08-01
RUN rustup toolchain install "$RUSTUP_TOOLCHAIN" --profile minimal
WORKDIR $SRC/nagios
COPY . $SRC/nagios
COPY .clusterfuzzlite/build.sh $SRC/
