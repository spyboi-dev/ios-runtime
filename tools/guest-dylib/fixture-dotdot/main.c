// Dot-dot lookup fixture: guest-visible path resolution
// checks through the libSystem bridge (open/stat/lstat/
// chdir/unlink/readlink). Each row prints
// "DOTDOT <case> PASS" or "DOTDOT <case> FAIL" to stdout;
// main returns 42 only when every row passes, otherwise
// 10 + the failed row index. Oracle: iDroid 64774fb
// (#399) — XNU namei checks the prefix before taking
// "." or "..", so a file prefix is ENOTDIR and a missing
// prefix is ENOENT, and ".." after a symlink resolves
// against the target's directory.

extern int *__error(void);
int open(const char *path, int flags, ...);
int close(int fd);
long read(int fd, void *buf, unsigned long count);
long write(int fd, const void *buf, unsigned long count);
int stat(const char *path, void *buf);
int lstat(const char *path, void *buf);
int mkdir(const char *path, int mode);
int symlink(const char *target, const char *path);
int chdir(const char *path);
int unlink(const char *path);
long readlink(const char *path, char *buf, unsigned long size);

#define ENOENT_V 2
#define ENOTDIR_V 20
#define O_RDONLY_V 0
#define O_WRONLY_V 1
#define O_CREAT_V 0x200
#define O_TRUNC_V 0x400
#define S_IFMT_V 0170000
#define S_IFDIR_V 0040000
#define S_IFREG_V 0100000
#define S_IFLNK_V 0120000

static int row_index = 0;

static unsigned long str_len(const char *s) {
    unsigned long n = 0;
    while (s[n]) n++;
    return n;
}

static void print_line(const char *a, const char *b) {
    write(1, a, str_len(a));
    write(1, b, str_len(b));
    write(1, "\n", 1);
}

#define ROW(name, cond)                          \
    do {                                         \
        row_index++;                             \
        if (cond) {                              \
            print_line("DOTDOT " name " ", "PASS"); \
        } else {                                 \
            print_line("DOTDOT " name " ", "FAIL"); \
            return 10 + row_index;               \
        }                                        \
    } while (0)

static int errno_now(void) { return *__error(); }

static int write_file(const char *path, const char *text) {
    int fd = open(path, O_WRONLY_V | O_CREAT_V | O_TRUNC_V, 0644);
    if (fd < 0) return -1;
    long n = write(fd, text, str_len(text));
    close(fd);
    return n == (long)str_len(text) ? 0 : -1;
}

// Open and read the whole file; 1 when contents match.
static int read_equals(const char *path, const char *expected) {
    int fd = open(path, O_RDONLY_V);
    if (fd < 0) return 0;
    char buf[64];
    long n = read(fd, buf, sizeof(buf) - 1);
    close(fd);
    if (n < 0) return 0;
    buf[n] = 0;
    unsigned long want = str_len(expected);
    if ((unsigned long)n != want) return 0;
    for (unsigned long i = 0; i < want; i++) {
        if (buf[i] != expected[i]) return 0;
    }
    return 1;
}

static int open_fails_with(const char *path, int want_errno) {
    int fd = open(path, O_RDONLY_V);
    if (fd >= 0) {
        close(fd);
        return 0;
    }
    return errno_now() == want_errno;
}

// Mode field of the bridge stat buffer: u16 at offset 4.
static int stat_mode(const char *path, int follow) {
    char buf[144];
    int rc = follow ? stat(path, buf) : lstat(path, buf);
    if (rc != 0) return -1;
    unsigned short mode = *(unsigned short *)(buf + 4);
    return mode & S_IFMT_V;
}

static int stat_fails_with(const char *path, int want_errno) {
    char buf[144];
    if (stat(path, buf) == 0) return 0;
    return errno_now() == want_errno;
}

int main(int argc, char **argv) {
    (void)argc;
    (void)argv;

    // Setup: /dir/sub, /other/dir, files, and two symlinks
    // to /other/dir (absolute and relative targets).
    ROW("setup-mkdir", mkdir("/dir", 0755) == 0 && mkdir("/dir/sub", 0755) == 0 &&
                           mkdir("/other", 0755) == 0 && mkdir("/other/dir", 0755) == 0);
    ROW("setup-files", write_file("/dir/file", "DIRFILE") == 0 &&
                           write_file("/file", "ROOTFILE") == 0 &&
                           write_file("/other/file", "OTHER") == 0 &&
                           write_file("/dir/del", "DEL") == 0);
    ROW("setup-symlinks", symlink("/other/dir", "/link") == 0 &&
                              symlink("other/dir", "/rellink") == 0);

    // The table.
    ROW("/dir/file/.. -> ENOTDIR", open_fails_with("/dir/file/..", ENOTDIR_V));
    ROW("/missing/../dir -> ENOENT", open_fails_with("/missing/../dir", ENOENT_V));
    ROW("/dir/sub/../file resolves", read_equals("/dir/sub/../file", "DIRFILE"));
    ROW("/link/../file -> /other/file", read_equals("/link/../file", "OTHER"));
    ROW("/rellink/../file -> /other/file", read_equals("/rellink/../file", "OTHER"));
    ROW("/file/. -> ENOTDIR", open_fails_with("/file/.", ENOTDIR_V));
    ROW("/dir/. -> dir", stat_mode("/dir/.", 1) == S_IFDIR_V);
    ROW("/../file stays in sandbox", read_equals("/../file", "ROOTFILE"));
    ROW("/../../other/file stays in sandbox", read_equals("/../../other/file", "OTHER"));
    ROW("/file/../other/file -> ENOTDIR", open_fails_with("/file/../other/file", ENOTDIR_V));
    ROW("/dir/file/ -> ENOTDIR", open_fails_with("/dir/file/", ENOTDIR_V));
    ROW("stat /file/. -> ENOTDIR", stat_fails_with("/file/.", ENOTDIR_V));
    ROW("lstat /link is symlink", stat_mode("/link", 0) == S_IFLNK_V);
    ROW("stat /link is dir", stat_mode("/link", 1) == S_IFDIR_V);
    ROW("lstat /link/../file is file", stat_mode("/link/../file", 0) == S_IFREG_V);
    ROW("stat /dir/sub/../../file is file",
        stat_mode("/dir/sub/../../file", 1) == S_IFREG_V);
    {
        char buf[64];
        long n = readlink("/link", buf, sizeof(buf) - 1);
        int ok = n == 10;
        if (ok) {
            const char *want = "/other/dir";
            for (int i = 0; i < 10; i++) ok = ok && buf[i] == want[i];
        }
        ROW("readlink /link", ok);
    }
    ROW("chdir /dir/file/.. -> ENOTDIR",
        chdir("/dir/file/..") == -1 && errno_now() == ENOTDIR_V);
    ROW("chdir /missing/.. -> ENOENT",
        chdir("/missing/..") == -1 && errno_now() == ENOENT_V);
    ROW("chdir /dir/. ok", chdir("/dir/.") == 0);
    ROW("unlink /missing/../x -> ENOENT",
        unlink("/missing/../x") == -1 && errno_now() == ENOENT_V);
    ROW("unlink /dir/sub/../del ok", unlink("/dir/sub/../del") == 0);
    ROW("stat /dir/del gone", stat_fails_with("/dir/del", ENOENT_V));
    ROW("escape symlink clamps", symlink("../../../file", "/esc") == 0 &&
                                     read_equals("/esc", "ROOTFILE"));
    ROW("/dir/../../file stays in sandbox",
        read_equals("/dir/../../file", "ROOTFILE"));

    return 42;
}
