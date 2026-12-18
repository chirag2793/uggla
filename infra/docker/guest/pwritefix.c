// Sends pwrite()/pwritev() back to the pwrite64/pwritev system calls.
//
// musl 1.2.6 (Alpine 3.25) implements pwrite() and pwritev() with pwritev2(..., RWF_NOAPPEND).
// Chromium's own seccomp-bpf policy (in its GPU and other sandboxed processes) allows
// pwrite64 and pwritev but not pwritev2, so the first pwrite() in such a process is killed
// with SIGSYS and the browser aborts ("GPU process isn't usable"). This library is loaded
// into Chromium with LD_PRELOAD and calls the older system calls directly. Chromium's sandbox
// stays on; nothing is allowed that its policy did not already allow.
#define _GNU_SOURCE
#include <sys/syscall.h>
#include <sys/types.h>
#include <sys/uio.h>
#include <unistd.h>

ssize_t pwrite(int fd, const void *buf, size_t n, off_t off) {
  return syscall(SYS_pwrite64, fd, buf, n, off);
}
ssize_t pwrite64(int fd, const void *buf, size_t n, off_t off) {
  return syscall(SYS_pwrite64, fd, buf, n, off);
}
ssize_t pwritev(int fd, const struct iovec *iov, int cnt, off_t off) {
  return syscall(SYS_pwritev, fd, iov, (long)cnt, (long)off, (long)((long long)off >> 32));
}
ssize_t pwritev64(int fd, const struct iovec *iov, int cnt, off_t off) {
  return syscall(SYS_pwritev, fd, iov, (long)cnt, (long)off, (long)((long long)off >> 32));
}
