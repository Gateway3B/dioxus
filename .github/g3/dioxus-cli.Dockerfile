# syntax=docker/dockerfile:1
# The Dioxus CLI from one fork commit, built once so the g3 apps' image builds
# can copy it instead of compiling it (about 20 minutes) every time. Built on
# bookworm, the oldest base those apps use, so its glibc suits all of them.
FROM rust:1.95-bookworm AS build
ARG DIOXUS_REV
RUN test -n "$DIOXUS_REV" \
    && cargo install --git https://github.com/Gateway3B/dioxus --rev "$DIOXUS_REV" \
        dioxus-cli --locked --root /out \
    && ldd /out/bin/dx

FROM scratch
COPY --from=build /out/bin/dx /dx
