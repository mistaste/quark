// Synthetic APFS-only validation of the Unix extraction primitives.
// Run via run-apfs-probe.sh; does not touch any existing file.
#define _DARWIN_C_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <sys/xattr.h>
#include <unistd.h>

static unsigned checks;
static void check(int ok, const char *label) {
    if (!ok) {
        fprintf(stderr, "FAIL %s (errno=%d)\n", label, errno);
        exit(1);
    }
    ++checks;
    printf("PASS %s\n", label);
}
static int directory(int parent, const char *name) {
    return openat(parent, name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
}
static int create_new(int parent, const char *name) {
    return openat(parent, name, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0600);
}
static void write_new(int parent, const char *name, const char *contents) {
    int fd = create_new(parent, name);
    check(fd >= 0, "exclusive create");
    const size_t n = strlen(contents);
    check(write(fd, contents, n) == (ssize_t)n, "write synthetic bytes");
    check(close(fd) == 0, "close synthetic file");
}
static void exact_bytes(int parent, const char *name, const char *expected) {
    int fd = openat(parent, name, O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
    check(fd >= 0, "open existing regular file");
    char buf[64];
    ssize_t n = read(fd, buf, sizeof(buf));
    check(n == (ssize_t)strlen(expected) && memcmp(buf, expected, (size_t)n) == 0, "bytes unchanged");
    check(close(fd) == 0, "close existing file");
}
static void absent(int parent, const char *name) {
    struct stat st;
    errno = 0;
    check(fstatat(parent, name, &st, AT_SYMLINK_NOFOLLOW) == -1 && errno == ENOENT, "expected name absent");
}
static void conflict(int parent, const char *from, const char *to) {
    errno = 0;
    check(renameatx_np(parent, from, parent, to, RENAME_EXCL) == -1 && errno == EEXIST, "exclusive rename rejects occupied destination");
}
static pid_t start_racer(int root, int pipefd[2], const char *from) {
    pid_t pid = fork();
    if (pid == 0) {
        close(pipefd[1]);
        char start;
        if (read(pipefd[0], &start, 1) != 1) _exit(90);
        int result = renameatx_np(root, from, root, "race-target", RENAME_EXCL);
        _exit(result == 0 ? 0 : errno == EEXIST ? 10 : 99);
    }
    check(pid > 0, "racer fork");
    return pid;
}
int main(int argc, char **argv) {
    if (argc != 2) return 2;
    int root = open(argv[1], O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
    check(root >= 0, "open dedicated fixture root");
    struct statfs fs;
    check(fstatfs(root, &fs) == 0 && strcmp(fs.f_fstypename, "apfs") == 0, "filesystem APFS");
    struct stat root_stat;
    check(fstat(root, &root_stat) == 0 && root_stat.st_uid == getuid() && (root_stat.st_mode & 0777) == 0700, "fixture private and user-owned");

    check(mkdirat(root, "outside", 0700) == 0, "create synthetic sibling outside staging");
    int outside = directory(root, "outside");
    check(outside >= 0, "open outside directory");
    write_new(outside, "sentinel", "original");
    check(mkdirat(root, "stage", 0700) == 0, "create private staging directory");
    int stage = directory(root, "stage");
    check(stage >= 0, "open staging handle");
    check(symlinkat("../outside", stage, "dir-link") == 0, "construct directory symlink");
    errno = 0;
    int wrong = directory(stage, "dir-link");
    check(wrong == -1 && (errno == ELOOP || errno == ENOTDIR), "openat refuses directory symlink");
    check(symlinkat("../outside/sentinel", stage, "leaf-link") == 0, "construct leaf symlink");
    errno = 0;
    wrong = create_new(stage, "leaf-link");
    check(wrong == -1 && (errno == ELOOP || errno == EEXIST), "exclusive create refuses leaf symlink");
    exact_bytes(outside, "sentinel", "original");

    check(mkdirat(stage, "inner", 0700) == 0, "create inner staging directory");
    int inner = directory(stage, "inner");
    check(inner >= 0, "anchor inner handle");
    // SIMULATED concurrent replacement while holding the inner handle.
    check(renameat(stage, "inner", stage, "moved-inner") == 0, "simulate directory rename");
    check(symlinkat("../outside", stage, "inner") == 0, "simulate symlink substitution");
    write_new(inner, "anchored", "safe");
    absent(outside, "anchored");
    int moved = directory(stage, "moved-inner");
    check(moved >= 0, "open renamed directory safely");
    exact_bytes(moved, "anchored", "safe");
    check(close(moved) == 0 && close(inner) == 0, "close anchored handles");
    check(unlinkat(stage, "dir-link", 0) == 0 && unlinkat(stage, "leaf-link", 0) == 0 && unlinkat(stage, "inner", 0) == 0, "remove synthetic links, do not follow");
    write_new(stage, "payload", "quark");
    int xf = openat(stage, "payload", O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
    check(xf >= 0, "open staged payload");
    static const char quarantine[] = "0000;0;QuarkFixture;";
    check(fsetxattr(xf, "com.apple.quarantine", quarantine, sizeof(quarantine)-1, 0, 0) == 0, "set synthetic quarantine metadata");
    close(xf);
    check(mkdirat(root, "occupied-dir", 0700) == 0, "existing directory fixture");
    write_new(root, "occupied-file", "file");
    check(symlinkat("occupied-dir", root, "occupied-link") == 0, "existing symlink fixture");
    conflict(root, "stage", "occupied-dir");
    conflict(root, "stage", "occupied-file");
    conflict(root, "stage", "occupied-link");
    struct stat linkstat;
    check(fstatat(root, "occupied-link", &linkstat, AT_SYMLINK_NOFOLLOW) == 0 && S_ISLNK(linkstat.st_mode), "existing destination link preserved");
    exact_bytes(root, "occupied-file", "file");
    int occupied = directory(root, "occupied-dir");
    check(occupied >= 0, "existing destination directory preserved");
    absent(occupied, "payload");
    close(occupied);
    check(renameatx_np(root, "stage", root, "published", RENAME_EXCL) == 0, "exclusive directory publication");
    absent(root, "stage");
    int published = directory(root, "published");
    check(published >= 0, "open published directory");
    struct stat old_stat, new_stat;
    check(fstat(stage, &old_stat) == 0 && fstat(published, &new_stat) == 0 &&
          old_stat.st_dev == new_stat.st_dev && old_stat.st_ino == new_stat.st_ino, "published same directory object");
    exact_bytes(published, "payload", "quark");
    xf = openat(published, "payload", O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
    check(xf >= 0, "open published payload");
    char xbuf[64];
    check(fgetxattr(xf, "com.apple.quarantine", xbuf, sizeof(xbuf), 0, 0) == (ssize_t)(sizeof(quarantine)-1) &&
          memcmp(xbuf, quarantine, sizeof(quarantine)-1) == 0, "quarantine metadata survives publication");
    close(xf);

    check(mkdirat(root, "race-a", 0700) == 0 && mkdirat(root, "race-b", 0700) == 0, "two concurrent source directories");
    int a = directory(root, "race-a"), b = directory(root, "race-b");
    check(a >= 0 && b >= 0, "open two race handles");
    write_new(a, "payload", "A");
    write_new(b, "payload", "B");
    int pipefd[2];
    check(pipe(pipefd) == 0, "start gate pipe");
    pid_t pa = start_racer(root, pipefd, "race-a");
    pid_t pb = start_racer(root, pipefd, "race-b");
    close(pipefd[0]);
    check(write(pipefd[1], "xx", 2) == 2, "release concurrent racers");
    close(pipefd[1]);
    int sa, sb;
    check(waitpid(pa, &sa, 0) == pa && waitpid(pb, &sb, 0) == pb, "wait for racers");
    check(WIFEXITED(sa) && WIFEXITED(sb), "both racers exit normally");
    int ea = WEXITSTATUS(sa), eb = WEXITSTATUS(sb);
    check((ea == 0 && eb == 10) || (ea == 10 && eb == 0), "exactly one no-replace winner");
    int winner = directory(root, "race-target");
    check(winner >= 0, "open race winner");
    exact_bytes(winner, "payload", ea == 0 ? "A" : "B");
    exact_bytes(ea == 0 ? b : a, "payload", ea == 0 ? "B" : "A");
    absent(root, ea == 0 ? "race-a" : "race-b");
    close(winner); close(a); close(b); close(stage); close(published); close(outside); close(root);
    printf("ALL %u APFS CHECKS PASSED\n", checks);
    return 0;
}
