# An old system on purpose: programs run on the one they were built on and on
# newer ones. This is glibc 2.27, from 2018.
FROM ubuntu:18.04
RUN apt-get update && apt-get install -y --no-install-recommends \
    gcc libc6-dev pkg-config squashfs-tools libasound2-dev libvulkan1 \
    libwayland-client0 libx11-6 libx11-xcb1 libxcursor1 libxi6 libxkbcommon0 libxkbcommon-x11-0
