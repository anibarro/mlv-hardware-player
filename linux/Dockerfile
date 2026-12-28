# An old system on purpose: programs run on the one they were built on and on
# newer ones. This is glibc 2.27, from 2018. It compiles for ARM as well.
FROM ubuntu:18.04
RUN sed -i 's/^deb /deb [arch=amd64] /' /etc/apt/sources.list \
 && for part in bionic bionic-updates bionic-security; do \
      echo "deb [arch=arm64] http://ports.ubuntu.com/ubuntu-ports $part main universe"; \
    done > /etc/apt/sources.list.d/arm64.list \
 && dpkg --add-architecture arm64 \
 && apt-get update \
 && apt-get install -y --no-install-recommends \
      gcc libc6-dev gcc-aarch64-linux-gnu libc6-dev-arm64-cross pkg-config squashfs-tools \
      $(for lib in libasound2-dev libvulkan1 libwayland-client0 libx11-6 libx11-xcb1 \
          libxcursor1 libxi6 libxkbcommon0 libxkbcommon-x11-0; do echo $lib:amd64 $lib:arm64; done)
