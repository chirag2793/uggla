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

# Playwright for test scripts: playwright-core only, pinned by its lockfile hash, never a
# downloaded browser. It lives in /opt/uggla-node and is linked from /node_modules, so
# `require` and `import` of "playwright-core" work from any folder, /workspace included.
COPY playwright/package.json playwright/package-lock.json /opt/uggla-node/
RUN cd /opt/uggla-node \
    && PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1 npm ci --ignore-scripts --omit=dev --no-audit --no-fund \
    && npm cache clean --force \
    && ln -s /opt/uggla-node/node_modules /node_modules
COPY playwright/smoke.mjs /usr/local/share/uggla/playwright-smoke.mjs
COPY playwright/pipe-smoke.mjs /usr/local/share/uggla/devtools-pipe-smoke.mjs

# Chromium and Alpine 3.25's musl disagree about pwrite(). musl 1.2.6 implements pwrite() and
# pwritev() with pwritev2(..., RWF_NOAPPEND); Chromium's own seccomp-bpf policy allows pwrite64
# and pwritev but not pwritev2, so a sandboxed Chromium process is killed (SIGSYS) the first time
# it calls pwrite() and the browser aborts with "GPU process isn't usable". This small library
# sends pwrite*() back to the old system calls. It is loaded into every process here, which
# changes nothing else, and it lets Chromium keep its sandbox on. The smoke test fails if it
# stops working. Drop it once Chromium's policy allows pwritev2.
COPY pwritefix.c /tmp/pwritefix.c
RUN gcc -shared -fPIC -O2 -Wall -Wextra -o /usr/local/lib/libuggla-pwritefix.so /tmp/pwritefix.c \
    && rm /tmp/pwritefix.c
ENV LD_PRELOAD=/usr/local/lib/libuggla-pwritefix.so

COPY sandboxd /usr/local/bin/sandboxd
# The Chromium that Playwright starts. It drops the flags that turn Chromium's sandbox off
# (Playwright adds one to every launch by default) and uses the egress proxy.
COPY uggla-chromium /usr/local/bin/uggla-chromium
COPY LICENSES.txt /usr/share/doc/uggla/LICENSES.txt
RUN chmod 0755 /usr/local/bin/sandboxd /usr/local/bin/uggla-chromium \
    && chmod 0644 /usr/local/share/uggla/playwright-smoke.mjs /usr/local/share/uggla/devtools-pipe-smoke.mjs

USER 65534:65534
ENV HOME=/workspace
ENV UGGLA_BROWSER_BIN=/usr/lib/chromium/chromium
ENV UGGLA_BROWSER_PROFILE=/workspace/.chrome-profile
# playwright-core does not read PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH itself: scripts pass it as
# `executablePath`, as the bot's shell tool description says.
ENV PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1 \
    PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH=/usr/local/bin/uggla-chromium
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
