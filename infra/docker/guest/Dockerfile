# Bot Computer guest image (`013-bot-computer`, T002).
# Keeps non-root UID 65534, read-only rootfs compatibility, Chromium internal sandbox ON
# (no --no-sandbox, and the launcher wrapper that reads CHROMIUM_USER_FLAGS is bypassed; narrow seccomp in uggla-sandbox allows unprivileged userns), and network=none.
# Alpine 3.25 is supported until 2028-11-01; its community packages (chromium, libreoffice) get
# fixes only until the next stable Alpine release, so move to each new release when it ships.
FROM alpine:3.25.1@sha256:deacde40308b959536d03736c06b3d40e090189155a25fe244ec5c606cf9dc2e

# Office documents (Word, Excel, PowerPoint, PDF) are made and edited with python-docx, openpyxl,
# python-pptx and pypdf; LibreOffice converts between formats and exports PDF. Checked by
# scripts/check-guest-office.sh.

# Exact versions with wheel hashes; see requirements.txt.
COPY requirements.txt /tmp/guest-requirements.txt

RUN apk add --no-cache \
      chromium \
      nss \
      freetype \
      harfbuzz \
      ca-certificates \
      font-noto \
      ttf-freefont \
      git \
      curl \
      bash \
      python3 \
      py3-pip \
      nodejs \
      npm \
      build-base \
      libffi-dev \
      openssl-dev \
      xvfb \
      openbox \
      xterm \
      xdotool \
      scrot \
      xclip \
      libreoffice-writer \
      libreoffice-calc \
      libreoffice-impress \
      poppler-utils \
      py3-openpyxl \
      py3-lxml \
      py3-pillow \
    && pip install --no-cache-dir --break-system-packages --require-hashes --no-deps \
         --only-binary=:all: -r /tmp/guest-requirements.txt \
    && rm /tmp/guest-requirements.txt \
    && mkdir -p /workspace /workspace/.chrome-profile /run/uggla-chan \
    && chown -R 65534:65534 /workspace

COPY sandboxd /usr/local/bin/sandboxd
COPY LICENSES.txt /usr/share/doc/uggla/LICENSES.txt
RUN chmod 0755 /usr/local/bin/sandboxd

USER 65534:65534
ENV HOME=/workspace
ENV UGGLA_BROWSER_BIN=/usr/lib/chromium/chromium
ENV UGGLA_BROWSER_PROFILE=/workspace/.chrome-profile
# The root filesystem is read-only and the user is not root, so installs go to the workspace.
# The internet is reachable only through the filtered egress proxy (HTTP(S)_PROXY is set by the
# host when the computer is created); the container itself still has no network interface.
ENV PIP_BREAK_SYSTEM_PACKAGES=1 \
    PYTHONUSERBASE=/workspace/.local \
    NPM_CONFIG_PREFIX=/workspace/.npm-global \
    NPM_CONFIG_CACHE=/workspace/.cache/npm \
    PIP_CACHE_DIR=/workspace/.cache/pip \
    XDG_CACHE_HOME=/workspace/.cache \
    PATH=/workspace/.local/bin:/workspace/.npm-global/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
WORKDIR /workspace
ENTRYPOINT ["/usr/local/bin/sandboxd"]
