# Threat Model: Core Platform Foundation (S0–S1)

Addresses Security Checklist open items (`CHK004`, `CHK008`, `CHK018`, `CHK020`).

## 1. Scope & Trust Boundaries

1. **Control Plane ↔ Hosted Database (`uggla-store-pg`)**: Network boundary inside AWS VPC (`app` tier → `data` tier). Enforces `sslmode=verify-full` + TLS 1.3-only preflight + `pg_stat_ssl` check + transaction-local `app.org_id` with `FORCE ROW LEVEL SECURITY` and `NOBYPASSRLS`.
2. **Local App ↔ Local Store (`uggla-store-sqlite`)**: Host filesystem boundary. SQLCipher AES-256 (`cipher_page_size=4096`) keyed via OS keychain or Argon2id (`m=65536`, `t=3`, `p=4`); fails closed (`StoreError::WrongKey`) with zero plaintext fallback.
3. **Host (`sandboxd-host` / `ContainerDriver`) ↔ Guest (`sandboxd`)**: Unix socket (`0666`, so the container's own user can open it) in a `0711` folder whose parent is `0700`, which keeps other users of the host out (container) or vsock CID 2 port 5252 (microVM). Guest dials outward; zero listening network ports inside guest.
4. **Guest ↔ External Network (`EgressProxy`)**: Container network mode `none` / proxy-only route. Proxy resolves DNS itself and checks resolved IPs twice (lookup + connect-time) against RFC1918, loopback, link-local (`169.254.169.254`), CGNAT, ULA, multicast, and IPv4-mapped IPv6. The host's own addresses are blocked too, read from its network interfaces and again every 30 seconds, and so are private addresses wrapped in NAT64, 6to4 or Teredo. A server that itself runs in a container sees only that container's addresses, so there the machine's public address stays reachable.

## 2. STRIDE Summary

| Threat | Target | Control in S0–S1 | Verification |
| --- | --- | --- | --- |
| **Spoofing** | Guest channel `Hello` | `start_token`, new at each start of a computer, HMAC-SHA256(`sandbox_id \|\| nonce`), constant-time compare. The token also opens proxy tunnels while the computer runs, and programs inside it can read it: it proves which computer is calling, not which program | `sandbox_faults.rs` |
| **Tampering** | Audit log rows | `audit_no_update`/`audit_no_delete`/`audit_no_truncate` triggers + `row_hash` HMAC chain | `contract/`, `audit_props.rs` |
| **Repudiation** | Actions & operator access | Append-only zero-PII audit chain + AWS CloudTrail WORM + JIT `PT1H` | `audit_props.rs`, `iam_jit` |
| **Info Disclosure** | Secrets, PII, cross-tenant rows | Redacted `Debug`, `Zeroizing`, `FORCE RLS`, SQLCipher, `TelemetryScrubber` | `store_security.rs`, `log_leaks.rs`, `zeroize_probe.rs` |
| **Denial of Service** | Frame decoder / telemetry flood | 4 MiB frame cap, 8 KiB span cap, token-bucket limiter, container quotas | `protocol.rs`, `sandbox_telemetry.rs`, `sandbox_hardening.rs` |
| **Elevation of Privilege** | Container escape / path traversal / SSRF | Non-root `65534`, `CapDrop: ALL`, `no-new-privileges`, RO rootfs, `confine_path`, `EgressProxy` | `sandbox_hardening.rs`, `sandbox_egress.rs`, `sandbox_faults.rs` |

## 3. Open Design Controls & Follow-Up Ownership

- **Hosted Container Admission Rule (`CHK004`)**: `uggla_sandbox::driver::check_driver_admission` explicitly rejects `(TenantTrustTier::UntrustedPublic, IsolationKind::Container)`. Untrusted public tenants are blocked at admission until Firecracker/Kata microVM drivers + external security review complete in **S5** (Owner: Chirag).
- **Per-Org Chain Key Rotation (`CHK008`)**: `org_audit_keys` stores XChaCha20-Poly1305 wrapped `chain_key_enc`. Before **S2** GA, add `key_version` + chain checkpoint epoch rotation so rotating `chain_key` starts a new verified epoch linked by a signed checkpoint row (Owner: Chirag, target: S2).
- **Alerting & Audit-Buffer Saturation (`CHK018`)**:
  - CI/nightly gate failures open a `nightly-failure` / `security` GitHub issue assigned to the on-call owner (`@chirag2793`).
  - When SIEM WORM buffer forwarding lands in **S3**, vault credential fills fail closed when the local WORM buffer exceeds capacity and emit high-severity metrics/alerts.
- **Retention TTL Enforcement (`CHK014`)**: `retention_policies` schema enforces `ttl_days > 0` now; default 7-day purge for ephemeral media runs in the **S2** reaper (`uggla-scheduler`).
