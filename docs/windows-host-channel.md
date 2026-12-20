# Bot computers on Windows: the host channel

Status: implemented for Docker Desktop (WSL2 backend). Linux keeps the Unix-socket channel.

## Problem

A bot computer is a Linux container. Its guest daemon (`sandboxd`) dials **out** to the host over
one Unix socket, `chan.sock`, that the host bind-mounts into the container. The shell, the egress
tunnels and the browser all travel over it, and the container has no network (`network_mode: none`).

On Windows the container runs in a Linux VM. A Unix socket created on the Windows side is visible
in a bind mount but cannot be connected to from the container (tested: the file shows up,
`connect()` returns `ECONNREFUSED`). tokio also has no Unix sockets on Windows.

## Design

The container keeps its own private socket and the host reaches it through Docker's attach stream.
No host mount and no network are added.

```
guest sandboxd --Unix socket (inside the container, tmpfs)--> sandboxd relay (container PID 1)
                                                                    |  stdin/stdout of the container
                                                                    v  (Docker attach stream)
                                         server: MuxAcceptor -> HostChannelListener (unchanged logic)
```

- The container's command is `sandboxd relay`. It listens on `/run/uggla-chan/chan.sock` (a tmpfs
  owned by the guest user), starts the normal guest as a child, and forwards every connection the
  guest opens over its stdin/stdout.
- Many guest connections (the shell channel, and one per browser tunnel) share that one stream. A
  small frame format carries them: `kind(1) | connection id(4) | length(4) | payload`, with kinds
  OPEN, DATA and CLOSE. Payloads are capped at 64 KiB and at most 64 connections are open at once.
- On the host, each OPEN becomes a stream handed to the existing channel code, so the HMAC Hello
  with the per-run start token, the frame limits and the egress policy are exactly the same code
  that runs on Linux.
- The transport is chosen per host: Windows uses the relay; Linux keeps the mounted Unix socket.
  `UGGLA_SANDBOX_CHANNEL=relay|socket` overrides it (for testing the relay on Linux).

## What it keeps

- The container still has no network interface and no mount from the host except `/workspace`.
- The guest still has to authenticate with the start token before anything is accepted.
- The host's egress proxy still decides every outbound connection; private and internal addresses
  stay blocked on the host side.
- The Docker API is reached over Docker Desktop's named pipe, not a TCP port.

## What it does not change

The wire protocol between host and guest, the guest image contents, and the Linux code path.
