# Isolation status (2026-12-25)

Where sandbox isolation stands today, what is missing before untrusted tenants can get bot
computers, and why the missing part is not stubbed in. Written for the review that found it
missing; the plan itself is [plan.md](plan.md) Phase B and [tasks.md](tasks.md) T004 to T007.

## What exists

- **Containers are the default for bot computers** (`crates/uggla-sandbox/src/container.rs`), with
  the hardening in constitution principle III: non-root, capabilities dropped, read-only base
  image, no host mounts, no Docker socket, egress through the policy proxy, a seccomp profile for
  Chromium.
- **Bot computers exist only in the self-hosted edition.** `crates/uggla-agent/src/api.rs` builds
  the sandbox manager only for `Edition::Local`. The hosted edition creates no bot computers at
  all, so no hosted tenant runs on a container today.
- **An admission rule** (`check_driver_admission` in `crates/uggla-sandbox/src/driver.rs`) refuses
  untrusted public tenants on containers. It is an exhaustive match with no wildcard, so a new tier
  or isolation kind needs an explicit decision. The MCP stdio sandbox and the bot-computer manager
  both call it. The manager always names the self-hosted tier, because it only runs there.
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
| Fail closed: `FirecrackerDriver::new` checks KVM, binaries, images, chroot base and root, and lists every gap; a guest that doesn't authenticate in time is killed and its jail removed; a host that can't run it starts no bot computers | Built and tested |
| Guest side: `sandboxd` reads `UGGLA_BOOT_CONFIG_DEVICE` and dials vsock | Built; booted on real KVM (below) |

**Wired into bot computers (2026-12-25).** A self-hosted server started with
`UGGLA_SANDBOX=firecracker` uses it, in a build with the `microvm` feature:

| Piece | State |
| --- | --- |
| Terminal, browser, desktop, saved logins and file tools | On both drivers through one trait (`crates/uggla-sandbox/src/computer.rs`), over the same authenticated channel |
| The Files page, uploads, downloads, clearing saved logins | Through the guest when the files are not on the host (`crates/uggla-agent/tests/guest_only_files.rs`) |
| Root for the bot (`UGGLA_FC_BOT_ROOT=1`) | A second disk per bot laid over the read-only, pinned system. No network interface for root either |
| VMs left by a crashed server | Killed and removed before the first start; a lock keeps two servers off one jail folder |
| Killing a VM | Only a process that runs as the VM's own user. Before, a pid file the VMM could rewrite was trusted, by a server running as root |
| Stopping | The guest writes its disks first |
| Guest image | `scripts/build-microvm-image.sh --from uggla/guest:013`: the container's browser, desktop and tools |

**Booted under emulation**: `firecracker_emulated` runs the driver with the real 6.1.141 kernel, disks,
init, `sandboxd` and vsock channel, with QEMU in place of Firecracker and its jailer. Checked there: an
ordinary user without root by default; only loopback; the metadata address refused by the host's
egress check from inside the guest; a terminal; Chromium with its sandbox on, and the desktop (full
image); root, a package installed with `apk`, and both disks kept over a restart; the image unchanged.
It needs its images named in the environment, so CI compiles it and skips it.

**Run in the app on real KVM, since the wiring** (2026-12-25, Firecracker 1.19 with its jailer, guest
kernel 6.1.155, one x86-64 host, the bots' tool calls from a stand-in model). Checked by hand:

- An ordinary user by default, only loopback, and installing refused.
- A public page loads through the proxy; the metadata address, the router and the host are refused.
- Live View's desktop, browser and terminal, and taking control; a file uploaded and downloaded unchanged.
- Files kept over sleep, and with `UGGLA_FC_BOT_ROOT=1` a package installed with `apk` too. Waking took
  about 20 seconds.
- A process that used all the VM's memory was ended inside the VM; the VM and the server kept running.
- After `kill -9` on the server its VMs were gone, the next start cleaned up after them, and files were kept.
- A second server on the same jail folder refused to start.
- The system image's SHA-256 did not change.

The two `firecracker_kvm` tests below also pass with Firecracker 1.19.

**Booted on real KVM, before the wiring** (Firecracker 1.18.0, guest kernel 6.1.155, x86-64 host): the
`firecracker_kvm` tests boot the guest through the jailer (as root) and without it (no root).
Both authenticate over vsock and see only loopback. The unjailed test also checks the guest
runs as an ordinary user with a writable workspace and a read-only root. The guest image comes
from `scripts/build-microvm-image.sh` and has no browser. Without `/dev/kvm` or the `UGGLA_FC_*`
settings both tests skip, as they do in CI.

Not checked on real hardware yet: the cgroup limits and seccomp filter actually in force, a real model
driving a VM, and any other host.

Not done in this slice: the host agent and its mTLS link, image signatures, volume encryption,
snapshots, and the 001 conformance suite against this driver. Without the host agent the whole server
runs as root. Virtualization.framework on macOS is as before: a driver shape with no helper behind it.
Docker inside a VM is not set up.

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

## Why it is not switched on for tenants

Step 6 is an outside review. So nothing selects the driver for real tenants: the hosted edition still
creates no bot computers, and admission still refuses anything new by default. Turning that on needs
steps 1, 4, 5 and 6 above. A person who runs their own server may choose it for their own bots.
