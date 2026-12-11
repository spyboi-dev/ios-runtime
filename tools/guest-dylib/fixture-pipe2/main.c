// Pipe2/dup3 fixture (round 22, Darwin 27 SYS_pipe2 148 /
// SYS_dup3 149): drives the guest libSystem C surface the
// way an iOS 27 SDK library's wakeup-pair setup does.
// Returns 42 only when every check holds; each failed check
// returns 10 + its index.

int pipe(int fds[2]);
int pipe2(int fds[2], int flags);
int dup(int fd);
int dup2(int from, int to);
int dup3(int from, int to, int flags);
int fcntl(int fd, int cmd, ...);
long read(int fd, void *buf, unsigned long count);
long write(int fd, const void *buf, unsigned long count);
int close(int fd);
int *__error(void);
#define errno (*__error())

#define O_NONBLOCK 0x0004
#define O_APPEND 0x0008
#define O_CLOEXEC 0x01000000
#define O_CLOFORK 0x08000000
#define FD_CLOEXEC 1
#define FD_CLOFORK 2
#define F_GETFD 1
#define F_SETFD 2
#define F_GETFL 3
#define F_SETFL 4
#define EBADF 9
#define EINVAL 22
#define EPIPE 32
#define EAGAIN 35

static int check_index = 0;

#define CHECK(cond)            \
    do {                       \
        check_index++;         \
        if (!(cond)) {         \
            return 10 + check_index; \
        }                      \
    } while (0)

int main(int argc, char **argv) {
    (void)argc;
    (void)argv;
    char buf[4];
    int fds[2];

    // The wakeup pair: pipe2(O_CLOEXEC|O_NONBLOCK).
    CHECK(pipe2(fds, O_CLOEXEC | O_NONBLOCK) == 0);
    int r = fds[0];
    int w = fds[1];
    CHECK(r >= 3 && w >= 3 && r != w);
    CHECK(fcntl(r, F_GETFD) == FD_CLOEXEC);
    CHECK(fcntl(w, F_GETFD) == FD_CLOEXEC);
    CHECK((fcntl(r, F_GETFL) & O_NONBLOCK) == O_NONBLOCK);
    // Empty nonblocking read with a writer open: EAGAIN.
    CHECK(read(r, buf, 1) == -1 && errno == EAGAIN);
    CHECK(write(w, "w", 1) == 1);
    CHECK(read(r, buf, 1) == 1 && buf[0] == 'w');

    // Unknown pipe2 bits: EINVAL, nothing allocated.
    int bad[2];
    CHECK(pipe2(bad, O_APPEND) == -1 && errno == EINVAL);
    CHECK(pipe2(bad, 0x1) == -1 && errno == EINVAL);

    // dup3 validation: from == to and non-descriptor flags
    // are EINVAL; an unopened from is EBADF.
    CHECK(dup3(r, r, 0) == -1 && errno == EINVAL);
    CHECK(dup3(r, 20, O_NONBLOCK) == -1 && errno == EINVAL);
    CHECK(dup3(99, 20, 0) == -1 && errno == EBADF);
    CHECK(dup3(r, -1, 0) == -1 && errno == EBADF);

    // dup3 onto 20 with O_CLOEXEC: descriptor flags come
    // from the argument alone.
    CHECK(dup3(r, 20, O_CLOEXEC) == 20);
    CHECK(fcntl(20, F_GETFD) == FD_CLOEXEC);
    // Replace 20 with the write end, flags 0: the number
    // now writes into the pipe, and the read alias is gone.
    CHECK(dup3(w, 20, 0) == 20);
    CHECK(fcntl(20, F_GETFD) == 0);
    CHECK(write(20, "x", 1) == 1);
    CHECK(read(r, buf, 1) == 1 && buf[0] == 'x');

    // F_SETFL moves O_NONBLOCK: cleared, the empty read is
    // the model's blocking answer 0; set again, EAGAIN.
    CHECK(fcntl(r, F_SETFL, 0) == 0);
    CHECK(read(r, buf, 1) == 0);
    CHECK(fcntl(r, F_SETFL, O_NONBLOCK) == 0);
    CHECK(read(r, buf, 1) == -1 && errno == EAGAIN);
    // F_SETFD sets and clears the descriptor flags.
    CHECK(fcntl(r, F_SETFD, FD_CLOEXEC | FD_CLOFORK) == 0);
    CHECK(fcntl(r, F_GETFD) == (FD_CLOEXEC | FD_CLOFORK));
    CHECK(fcntl(r, F_SETFD, 0) == 0);
    CHECK(fcntl(r, F_GETFD) == 0);

    // Last writer closes: the nonblocking read is EOF.
    CHECK(close(w) == 0);
    CHECK(close(20) == 0);
    CHECK(read(r, buf, 1) == 0);
    CHECK(close(r) == 0);

    // Last reader closes: the write is EPIPE.
    CHECK(pipe2(fds, 0) == 0);
    CHECK(close(fds[0]) == 0);
    CHECK(write(fds[1], "y", 1) == -1 && errno == EPIPE);
    CHECK(close(fds[1]) == 0);

    // Plain pipe still works and is born without flags;
    // dup2 onto itself is a no-op for an open descriptor.
    CHECK(pipe(fds) == 0);
    CHECK(fcntl(fds[0], F_GETFD) == 0);
    CHECK(dup2(fds[0], fds[0]) == fds[0]);
    CHECK(write(fds[1], "p", 1) == 1);
    CHECK(read(fds[0], buf, 1) == 1 && buf[0] == 'p');
    int alias = dup(fds[1]);
    CHECK(alias >= 3 && alias != fds[1]);
    CHECK(write(alias, "q", 1) == 1);
    CHECK(read(fds[0], buf, 1) == 1 && buf[0] == 'q');
    CHECK(close(alias) == 0);
    CHECK(close(fds[0]) == 0);
    CHECK(close(fds[1]) == 0);

    return 42;
}
