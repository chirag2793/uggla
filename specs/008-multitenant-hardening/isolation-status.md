# Isolation status (2026-12-14)

Where sandbox isolation stands today, what is missing before untrusted tenants can get bot
computers, and why the missing part is not stubbed in. Written for the review that found it
missing; the plan itself is [plan.md](plan.md) Phase B and [tasks.md](tasks.md) T004 to T007.

## What exists

- **One driver for bot computers: containers** (`crates/uggla-sandbox/src/container.rs`), with
  the hardening in constitution principle III: non-root, capabilities dropped, read-only base
  image, no host mounts, no Docker socket, egress through the policy proxy, a seccomp profile for
  Chromium.
- **Bot computers exist only in the self-hosted edition.** `crates/uggla-agent/src/api.rs` builds
  the sandbox manager only for `Edition::Local`. The hosted edition creates no bot computers at
  all, so no hosted tenant runs on a container today.
- **An admission rule** (`check_driver_admission` in `crates/uggla-sandbox/src/driver.rs`) refuses
  untrusted public tenants on containers. As of this change it is an exhaustive match with no
  wildcard, so a new tier or isolation kind needs an explicit decision. Today only the MCP stdio
  sandbox calls it; the bot-computer manager does not, because it only runs self-hosted.
- **Desktop drivers for people's own machines** (`drivers/vz.rs`, `drivers/hyperv.rs`,
  `drivers/whpx_qemu.rs`, `drivers/wsl2.rs`) are for the person's own computer, not for tenants.

## The microVM driver: first slice (2026-12-14)

`crates/uggla-sandbox/src/drivers/firecracker/`, compiled only with the `firecracker` feature on
Linux. It implements `SandboxDriver` and reports `IsolationKind::MicroVm`.

| Piece | State |
| --- | --- |
| Jailer per VM: chroot, own uid/gid (`UGGLA_FC_UID_BASE + slot`), cgroup v2 `cpu.max`/`memory.max`/`pids.max` from the quota, new pid namespace, Firecracker's default seccomp | Built; command line unit-tested |
| Machine: vCPUs and memory from the quota, SMT off, read-only root drive, writable workspace drive, read-only boot config drive, vsock | Built; API requests unit-tested |
| **No network interface, no MMDS.** The guest's only way out is vsock → `<jail>/v.sock_10240` → the existing `HostChannelListener` (HMAC `Hello`, then `serve_proxy_tunnels` with the live egress policy) | Built; tested with a real guest daemon over the socket |
| Kernel and rootfs pinned by SHA-256 and re-hashed in the jail right before every boot; refused if they are writable by others | Built and tested. **Pinned, not signed** |
| Workspace: persistent ext4 volume per bot, hard-linked into the jail (refused across filesystems rather than copied) | Built; **not encrypted** (T006) |
| Fail closed: `FirecrackerDriver::new` checks KVM, binaries, images, chroot base and root, and lists every gap; a guest that doesn't authenticate in time is killed and its jail removed; `UGGLA_SANDBOX=firecracker` refuses to start bot computers | Built and tested |
| Guest side: `sandboxd` reads `UGGLA_BOOT_CONFIG_DEVICE` and dials vsock | Built; booted on real KVM (below) |

**Booted on real KVM** (Firecracker 1.18.0, guest kernel 6.1.155, x86-64 host): the
`firecracker_kvm` tests boot the guest through the jailer (as root) and without it (no root).
Both authenticate over vsock and see only loopback. The unjailed test also checks the guest
runs as an ordinary user with a writable workspace and a read-only root. The guest image comes
from `scripts/build-microvm-image.sh` and has no browser. Without `/dev/kvm` or the `UGGLA_FC_*`
settings both tests skip, as they do in CI.

Not checked on real hardware yet: the cgroup limits and seccomp filter actually in force, egress
tunnels from inside a VM, and stop/restart with the workspace kept.

Not done in this slice: the host agent and its mTLS link, image signatures, volume encryption,
snapshots, the 001 conformance suite against this driver, and wiring it into bot computers (the
bot-computer manager still uses container-only calls: live terminal, browser, host-side
workspace files).

## What is missing

A first Firecracker driver slice exists (above); no Kata driver. Until the rest is done, hosted bot computers stay off. Building it
is spec 008 Phase B:

1. **T004 spike**: Firecracker with `jailer` on a bare-metal or nested-virtualisation host;
   networking (a TAP device per VM in its own network namespace, egress only through the policy
   proxy) and storage (read-only signed rootfs, per-bot writable volume encrypted with a
   per-tenant key) checked on real hardware.
2. **T005 driver and host agent**: a `SandboxDriver` implementation (`create`, `start`, `stop`,
   `destroy`, `exec`, `put_file`, `get_file`, `screenshot`, `health`) that talks to a host agent
   over vsock; the host agent is the only component on the fleet host with a network identity
   (outbound mTLS to the control plane). Kernel and rootfs images signed and verified before boot.
3. **T006 snapshots** with the credential rules in plan.md R4.
4. **T007** the 001 driver conformance suite run against the new driver.
5. **Wire admission into bot computers**: the hosted edition builds a sandbox manager only with a
   microVM driver, and `check_driver_admission` runs on every create with the org's trust tier.
6. **External security review** (constitution III, spec 008 SC for the pentest) before any
   untrusted tenant is admitted.

## Why the driver is not switched on

The driver now exists, but it has never booted a VM, and step 6 is an outside review. So
nothing selects it for real tenants: the hosted edition still creates no bot computers,
`UGGLA_SANDBOX=firecracker` is an error rather than a fallback, and admission still refuses
anything new by default. Turning it on needs steps 1, 4, 5 and 6 above.
