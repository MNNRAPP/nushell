#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/*
 * Models a toolchain archive that changes between a check and a later use.
 * The first read-only open of the downloaded archive sees the bytes on disk.
 * Every later read-only open sees TOOLCHAIN_SWAP_ALT instead.
 * Writes are not counted, so the downloader can create the file.
 */

static int (*real_open)(const char *, int, ...);
static int (*real_open64)(const char *, int, ...);
static int (*real_openat)(int, const char *, int, ...);
static int (*real_openat64)(int, const char *, int, ...);
static FILE *(*real_fopen)(const char *, const char *);
static FILE *(*real_fopen64)(const char *, const char *);
static int read_hits;

static void init_reals(void) {
  if (!real_open) {
    real_open = dlsym(RTLD_NEXT, "open");
    real_open64 = dlsym(RTLD_NEXT, "open64");
    real_openat = dlsym(RTLD_NEXT, "openat");
    real_openat64 = dlsym(RTLD_NEXT, "openat64");
    real_fopen = dlsym(RTLD_NEXT, "fopen");
    real_fopen64 = dlsym(RTLD_NEXT, "fopen64");
  }
}

static int path_matches(const char *path) {
  const char *base = getenv("TOOLCHAIN_SWAP_BASENAME");
  size_t n;
  size_t m;
  if (!path || !base || base[0] == '\0') {
    return 0;
  }
  n = strlen(path);
  m = strlen(base);
  if (n < m || memcmp(path + (n - m), base, m) != 0) {
    return 0;
  }
  return n == m || path[n - m - 1] == '/';
}

static int is_read(int flags) {
  return (flags & O_ACCMODE) == O_RDONLY;
}

static const char *read_path(const char *path) {
  const char *alt;
  if (!path_matches(path)) {
    return path;
  }
  read_hits++;
  if (read_hits == 1) {
    return path;
  }
  alt = getenv("TOOLCHAIN_SWAP_ALT");
  if (alt && alt[0] != '\0') {
    return alt;
  }
  return path;
}

static int open_with_mode(const char *path, int flags, mode_t mode) {
  init_reals();
  if (is_read(flags)) {
    path = read_path(path);
  }
  return real_open(path, flags, mode);
}

int open(const char *path, int flags, ...) {
  mode_t mode = 0;
  if (flags & (O_CREAT | O_TMPFILE)) {
    va_list ap;
    va_start(ap, flags);
    mode = (mode_t)va_arg(ap, int);
    va_end(ap);
  }
  return open_with_mode(path, flags, mode);
}

int open64(const char *path, int flags, ...) {
  mode_t mode = 0;
  init_reals();
  if (flags & (O_CREAT | O_TMPFILE)) {
    va_list ap;
    va_start(ap, flags);
    mode = (mode_t)va_arg(ap, int);
    va_end(ap);
  }
  if (is_read(flags)) {
    path = read_path(path);
  }
  return real_open64(path, flags, mode);
}

int openat(int dirfd, const char *path, int flags, ...) {
  mode_t mode = 0;
  init_reals();
  if (flags & (O_CREAT | O_TMPFILE)) {
    va_list ap;
    va_start(ap, flags);
    mode = (mode_t)va_arg(ap, int);
    va_end(ap);
  }
  if (is_read(flags)) {
    path = read_path(path);
  }
  return real_openat(dirfd, path, flags, mode);
}

int openat64(int dirfd, const char *path, int flags, ...) {
  mode_t mode = 0;
  init_reals();
  if (flags & (O_CREAT | O_TMPFILE)) {
    va_list ap;
    va_start(ap, flags);
    mode = (mode_t)va_arg(ap, int);
    va_end(ap);
  }
  if (is_read(flags)) {
    path = read_path(path);
  }
  return real_openat64(dirfd, path, flags, mode);
}

FILE *fopen(const char *path, const char *mode) {
  init_reals();
  if (mode && mode[0] == 'r') {
    path = read_path(path);
  }
  return real_fopen(path, mode);
}

FILE *fopen64(const char *path, const char *mode) {
  init_reals();
  if (mode && mode[0] == 'r') {
    path = read_path(path);
  }
  return real_fopen64(path, mode);
}
