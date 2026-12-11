// Sockets fixture: guest network egress end to end.
// Returns 42 only when every check agrees; each failed
// check returns 10 + its index so a probe failure names
// the broken behavior. Prints one SOCKETS line per area.

typedef unsigned long size_t;
typedef long ssize_t;
typedef unsigned int socklen_t;
typedef unsigned short uint16_t;
typedef unsigned int uint32_t;
typedef unsigned char uint8_t;

extern int *__error(void);
#define errno (*__error())

extern ssize_t write(int fd, const void *buf, size_t n);
extern ssize_t read(int fd, void *buf, size_t n);
extern int close(int fd);
extern int snprintf(char *buf, size_t n, const char *fmt, ...);
extern void *memset(void *dst, int v, size_t n);
extern void *memcpy(void *dst, const void *src, size_t n);
extern size_t strlen(const char *s);
extern int memcmp(const void *a, const void *b, size_t n);

#define AF_UNSPEC 0
#define AF_UNIX 1
#define AF_INET 2
#define AF_INET6 30
#define SOCK_STREAM 1
#define SOCK_DGRAM 2
#define SOL_SOCKET 0xffff
#define SO_ERROR 0x1007
#define SO_TYPE 0x1008
#define IPPROTO_TCP 6
#define TCP_NODELAY 1
#define MSG_PEEK 0x2
#define ENETUNREACH 51
#define EINPROGRESS 36
#define EAGAIN 35
#define ECONNREFUSED 61
#define F_GETFL 3
#define F_SETFL 4
#define O_NONBLOCK 0x4

struct sockaddr {
    uint8_t sa_len;
    uint8_t sa_family;
    char sa_data[14];
};
struct sockaddr_in {
    uint8_t sin_len;
    uint8_t sin_family;
    uint16_t sin_port;
    uint32_t sin_addr;
    char sin_zero[8];
};
struct in_addr {
    uint32_t s_addr;
};
struct addrinfo {
    int ai_flags;
    int ai_family;
    int ai_socktype;
    int ai_protocol;
    socklen_t ai_addrlen;
    char *ai_canonname;
    struct sockaddr *ai_addr;
    struct addrinfo *ai_next;
};
struct sa_endpoints {
    unsigned int sae_srcif;
    struct sockaddr *sae_srcaddr;
    socklen_t sae_srcaddrlen;
    struct sockaddr *sae_dstaddr;
    socklen_t sae_dstaddrlen;
};
struct kevent {
    unsigned long ident;
    short filter;
    unsigned short flags;
    unsigned int fflags;
    long data;
    void *udata;
};
struct pollfd {
    int fd;
    short events;
    short revents;
};
struct iovec {
    void *iov_base;
    size_t iov_len;
};
struct msghdr {
    void *msg_name;
    socklen_t msg_namelen;
    struct iovec *msg_iov;
    int msg_iovlen;
    void *msg_control;
    socklen_t msg_controllen;
    int msg_flags;
};

extern int socket(int domain, int type, int protocol);
extern int bind(int fd, const struct sockaddr *addr, socklen_t len);
extern int listen(int fd, int backlog);
extern int accept(int fd, struct sockaddr *addr, socklen_t *len);
extern int connect(int fd, const struct sockaddr *addr, socklen_t len);
extern int connectx(int fd, const struct sa_endpoints *endpoints,
                    unsigned int associd, unsigned int flags,
                    const struct iovec *iov, unsigned int iovlen,
                    size_t *bytes_sent);
extern int disconnectx(int fd, unsigned int associd, unsigned int flags);
extern ssize_t send(int fd, const void *buf, size_t len, int flags);
extern ssize_t recv(int fd, void *buf, size_t len, int flags);
extern ssize_t sendto(int fd, const void *buf, size_t len, int flags,
                      const struct sockaddr *addr, socklen_t addrlen);
extern ssize_t recvfrom(int fd, void *buf, size_t len, int flags,
                        struct sockaddr *addr, socklen_t *addrlen);
extern ssize_t sendmsg(int fd, const struct msghdr *msg, int flags);
extern ssize_t recvmsg(int fd, struct msghdr *msg, int flags);
extern int shutdown(int fd, int how);
extern int getsockname(int fd, struct sockaddr *addr, socklen_t *len);
extern int getpeername(int fd, struct sockaddr *addr, socklen_t *len);
extern int setsockopt(int fd, int level, int name, const void *value, socklen_t len);
extern int getsockopt(int fd, int level, int name, void *value, socklen_t *len);
extern int socketpair(int domain, int type, int protocol, int sv[2]);
extern int kqueue(void);
extern int kevent(int kq, const struct kevent *changelist, int nchanges,
                  struct kevent *eventlist, int nevents, const void *timeout);
extern int poll(struct pollfd *fds, unsigned int nfds, int timeout);
extern int fcntl(int fd, int cmd, ...);
extern int getaddrinfo(const char *node, const char *service,
                       const struct addrinfo *hints, struct addrinfo **res);
extern void freeaddrinfo(struct addrinfo *res);
extern int getnameinfo(const struct sockaddr *sa, socklen_t salen,
                       char *host, socklen_t hostlen,
                       char *serv, socklen_t servlen, int flags);
extern const char *gai_strerror(int code);

typedef const void *CFAllocatorRef;
typedef const void *SCNetworkReachabilityRef;
typedef unsigned int SCNetworkReachabilityFlags;
typedef void (*SCNetworkReachabilityCallBack)(SCNetworkReachabilityRef target,
                                              SCNetworkReachabilityFlags flags,
                                              void *info);
struct SCNetworkReachabilityContext {
    long version;
    void *info;
    void *retain;
    void *release;
    void *copyDescription;
};
extern SCNetworkReachabilityRef SCNetworkReachabilityCreateWithName(CFAllocatorRef alloc, const char *name);
extern SCNetworkReachabilityRef SCNetworkReachabilityCreateWithAddress(CFAllocatorRef alloc, const struct sockaddr *address);
extern int SCNetworkReachabilityGetFlags(SCNetworkReachabilityRef target, SCNetworkReachabilityFlags *flags);
extern int SCNetworkReachabilitySetCallback(SCNetworkReachabilityRef target, SCNetworkReachabilityCallBack callback, struct SCNetworkReachabilityContext *context);
extern int SCNetworkReachabilityScheduleWithRunLoop(SCNetworkReachabilityRef target, const void *runLoop, const void *mode);

static void say_fail(int check_no, int err_no, int line_no) {
    char buf[96];
    int n = 0;
    const char *p = "SOCKETS FAIL check=";
    while (*p) buf[n++] = *p++;
    char rev[16];
    int ri = 0, v = check_no;
    if (v == 0) rev[ri++] = '0';
    while (v > 0) { rev[ri++] = (char)('0' + v % 10); v /= 10; }
    while (ri > 0) buf[n++] = rev[--ri];
    p = " errno=";
    while (*p) buf[n++] = *p++;
    ri = 0; v = err_no;
    if (v == 0) rev[ri++] = '0';
    while (v > 0) { rev[ri++] = (char)('0' + v % 10); v /= 10; }
    while (ri > 0) buf[n++] = rev[--ri];
    p = " line=";
    while (*p) buf[n++] = *p++;
    ri = 0; v = line_no;
    if (v == 0) rev[ri++] = '0';
    while (v > 0) { rev[ri++] = (char)('0' + v % 10); v /= 10; }
    while (ri > 0) buf[n++] = rev[--ri];
    buf[n++] = '\n';
    write(1, buf, n);
}

static int check_index = 0;
static int reach_callback_count = 0;
static SCNetworkReachabilityFlags reach_callback_flags = 0;

#define CHECK(cond)            \
    do {                       \
        check_index++;         \
        if (!(cond)) {         \
            say_fail(check_index, errno, __LINE__); \
            return 10 + check_index; \
        }                      \
    } while (0)

static void say(const char *line) {
    write(1, line, strlen(line));
    write(1, "\n", 1);
}

static uint16_t port_of(const struct sockaddr_in *sin) {
    return (uint16_t)((sin->sin_port >> 8) | (sin->sin_port << 8));
}

static void make_loopback(struct sockaddr_in *sin, uint16_t port) {
    memset(sin, 0, sizeof(*sin));
    sin->sin_len = sizeof(*sin);
    sin->sin_family = AF_INET;
    sin->sin_port = (uint16_t)((port >> 8) | (port << 8));
    sin->sin_addr = 0x0100007f; // 127.0.0.1 in network order bytes
}

static void reach_callback(SCNetworkReachabilityRef target,
                           SCNetworkReachabilityFlags flags, void *info) {
    (void)target;
    (void)info;
    reach_callback_count++;
    reach_callback_flags = flags;
}

int main(int argc, char **argv) {
    (void)argc;
    (void)argv;

    // --- TCP loopback echo, listener bound via INADDR_ANY
    // must land on loopback (loopback-only listeners). ---
    int listener = socket(AF_INET, SOCK_STREAM, 0);
    CHECK(listener >= 0);
    struct sockaddr_in any;
    memset(&any, 0, sizeof(any));
    any.sin_len = sizeof(any);
    any.sin_family = AF_INET;
    any.sin_port = 0;
    any.sin_addr = 0; // INADDR_ANY
    CHECK(bind(listener, (struct sockaddr *)&any, sizeof(any)) == 0);
    CHECK(listen(listener, 4) == 0);
    struct sockaddr_in bound;
    socklen_t blen = sizeof(bound);
    CHECK(getsockname(listener, (struct sockaddr *)&bound, &blen) == 0);
    CHECK(bound.sin_family == AF_INET);
    CHECK(bound.sin_addr == 0x0100007f); // rewritten to 127.0.0.1
    uint16_t port = port_of(&bound);
    CHECK(port != 0);

    int client = socket(AF_INET, SOCK_STREAM, 0);
    CHECK(client >= 0);
    struct sockaddr_in dst;
    make_loopback(&dst, port);
    CHECK(connect(client, (struct sockaddr *)&dst, sizeof(dst)) == 0);
    struct sockaddr_in peer;
    socklen_t plen = sizeof(peer);
    CHECK(getpeername(client, (struct sockaddr *)&peer, &plen) == 0);
    CHECK(port_of(&peer) == port);

    int server = accept(listener, (struct sockaddr *)0, (socklen_t *)0);
    CHECK(server >= 0);
    CHECK(send(client, "ping", 4, 0) == 4);
    char buf[64];
    memset(buf, 0, sizeof(buf));
    CHECK(recv(server, buf, sizeof(buf), MSG_PEEK) == 4);
    CHECK(recv(server, buf, sizeof(buf), 0) == 4);
    CHECK(memcmp(buf, "ping", 4) == 0);
    CHECK(send(server, "pong", 4, 0) == 4);
    memset(buf, 0, sizeof(buf));
    CHECK(read(client, buf, sizeof(buf)) == 4);
    CHECK(memcmp(buf, "pong", 4) == 0);
    CHECK(write(client, "x", 1) == 1);
    memset(buf, 0, sizeof(buf));
    CHECK(recv(server, buf, sizeof(buf), 0) == 1);

    // sendmsg/recvmsg round trip.
    struct iovec iov[2];
    iov[0].iov_base = "ab";
    iov[0].iov_len = 2;
    iov[1].iov_base = "cd";
    iov[1].iov_len = 2;
    struct msghdr msg;
    memset(&msg, 0, sizeof(msg));
    msg.msg_iov = iov;
    msg.msg_iovlen = 2;
    CHECK(sendmsg(client, &msg, 0) == 4);
    memset(buf, 0, sizeof(buf));
    struct iovec riov[1];
    riov[0].iov_base = buf;
    riov[0].iov_len = sizeof(buf);
    struct msghdr rmsg;
    memset(&rmsg, 0, sizeof(rmsg));
    rmsg.msg_iov = riov;
    rmsg.msg_iovlen = 1;
    CHECK(recvmsg(server, &rmsg, 0) == 4);
    CHECK(memcmp(buf, "abcd", 4) == 0);
    say("SOCKETS tcp-echo ok");

    // --- kqueue multi-knote: two queues watch the server
    // socket; both fire, plus WRITE on the client. ---
    int kq1 = kqueue();
    int kq2 = kqueue();
    CHECK(kq1 >= 0 && kq2 >= 0);
    struct kevent change;
    memset(&change, 0, sizeof(change));
    change.ident = (unsigned long)server;
    change.filter = -1; // EVFILT_READ
    change.flags = 0x1; // EV_ADD
    CHECK(kevent(kq1, &change, 1, (struct kevent *)0, 0, (void *)0) == 0);
    CHECK(kevent(kq2, &change, 1, (struct kevent *)0, 0, (void *)0) == 0);
    change.ident = (unsigned long)client;
    change.filter = -2; // EVFILT_WRITE
    CHECK(kevent(kq1, &change, 1, (struct kevent *)0, 0, (void *)0) == 0);

    struct kevent events[4];
    CHECK(kevent(kq1, (struct kevent *)0, 0, events, 4, (void *)0) == 1);
    CHECK(events[0].filter == -2); // client writable, server not yet
    CHECK(send(client, "zz", 2, 0) == 2);
    int n1 = kevent(kq1, (struct kevent *)0, 0, events, 4, (void *)0);
    CHECK(n1 == 2); // server READ + client WRITE on one queue
    int saw_read = 0;
    for (int i = 0; i < n1; i++) {
        if (events[i].filter == -1) {
            saw_read = 1;
            CHECK(events[i].data == 2);
        }
    }
    CHECK(saw_read);
    CHECK(kevent(kq2, (struct kevent *)0, 0, events, 4, (void *)0) == 1);
    CHECK(events[0].filter == -1 && events[0].data == 2);
    memset(buf, 0, sizeof(buf));
    CHECK(recv(server, buf, sizeof(buf), 0) == 2);
    say("SOCKETS kqueue-multi-knote ok");

    // poll sees the same readiness.
    struct pollfd pfd;
    pfd.fd = server;
    pfd.events = 0x1; // POLLIN
    pfd.revents = 0;
    CHECK(poll(&pfd, 1, 0) == 0);
    CHECK(send(client, "q", 1, 0) == 1);
    CHECK(poll(&pfd, 1, 0) == 1);
    CHECK((pfd.revents & 0x1) != 0);
    CHECK(recv(server, buf, sizeof(buf), 0) == 1);
    say("SOCKETS poll ok");

    // --- Nonblocking connect to a refused port settles
    // with SO_ERROR == ECONNREFUSED. ---
    int refused_listener = socket(AF_INET, SOCK_STREAM, 0);
    CHECK(refused_listener >= 0);
    struct sockaddr_in raddr;
    make_loopback(&raddr, 0);
    CHECK(bind(refused_listener, (struct sockaddr *)&raddr, sizeof(raddr)) == 0);
    CHECK(listen(refused_listener, 1) == 0);
    socklen_t rlen = sizeof(raddr);
    CHECK(getsockname(refused_listener, (struct sockaddr *)&raddr, &rlen) == 0);
    uint16_t refused_port = port_of(&raddr);
    CHECK(close(refused_listener) == 0);

    int nb = socket(AF_INET, SOCK_STREAM, 0);
    CHECK(nb >= 0);
    int fl = fcntl(nb, F_GETFL, 0);
    CHECK(fl >= 0 && (fl & O_NONBLOCK) == 0);
    CHECK(fcntl(nb, F_SETFL, fl | O_NONBLOCK) == 0);
    fl = fcntl(nb, F_GETFL, 0);
    CHECK((fl & O_NONBLOCK) != 0);
    struct sockaddr_in rdst;
    make_loopback(&rdst, refused_port);
    CHECK(connect(nb, (struct sockaddr *)&rdst, sizeof(rdst)) == -1);
    CHECK(errno == EINPROGRESS);
    int soerr = 0;
    socklen_t elen = sizeof(soerr);
    int spins = 0;
    do {
        CHECK(getsockopt(nb, SOL_SOCKET, SO_ERROR, &soerr, &elen) == 0);
        spins++;
    } while (soerr == 0 && spins < 100000);
    CHECK(soerr == ECONNREFUSED);
    CHECK(close(nb) == 0);
    say("SOCKETS nonblock-connect ok");

    // --- UDP echo + QUIC fallback rule. ---
    int udp_server = socket(AF_INET, SOCK_DGRAM, 0);
    CHECK(udp_server >= 0);
    struct sockaddr_in uaddr;
    make_loopback(&uaddr, 0);
    CHECK(bind(udp_server, (struct sockaddr *)&uaddr, sizeof(uaddr)) == 0);
    socklen_t ulen = sizeof(uaddr);
    CHECK(getsockname(udp_server, (struct sockaddr *)&uaddr, &ulen) == 0);
    int udp_client = socket(AF_INET, SOCK_DGRAM, 0);
    CHECK(udp_client >= 0);
    CHECK(connect(udp_client, (struct sockaddr *)&uaddr, sizeof(uaddr)) == 0);
    CHECK(send(udp_client, "hello", 5, 0) == 5);
    struct sockaddr_in from;
    socklen_t fromlen = sizeof(from);
    memset(buf, 0, sizeof(buf));
    CHECK(recvfrom(udp_server, buf, sizeof(buf), 0, (struct sockaddr *)&from, &fromlen) == 5);
    CHECK(memcmp(buf, "hello", 5) == 0);
    CHECK(sendto(udp_server, "world", 5, 0, (struct sockaddr *)&from, fromlen) == 5);
    memset(buf, 0, sizeof(buf));
    CHECK(recv(udp_client, buf, sizeof(buf), 0) == 5);
    CHECK(memcmp(buf, "world", 5) == 0);
    CHECK(disconnectx(udp_client, 0, 0) == 0);

    int quic = socket(AF_INET, SOCK_DGRAM, 0);
    CHECK(quic >= 0);
    struct sockaddr_in qdst;
    memset(&qdst, 0, sizeof(qdst));
    qdst.sin_len = sizeof(qdst);
    qdst.sin_family = AF_INET;
    qdst.sin_port = (uint16_t)((443 >> 8) | (443 << 8));
    qdst.sin_addr = 0x070071cb; // 203.0.113.7
    CHECK(connect(quic, (struct sockaddr *)&qdst, sizeof(qdst)) == -1);
    CHECK(errno == ENETUNREACH);
    struct sa_endpoints endpoints;
    memset(&endpoints, 0, sizeof(endpoints));
    endpoints.sae_dstaddr = (struct sockaddr *)&qdst;
    endpoints.sae_dstaddrlen = sizeof(qdst);
    CHECK(connectx(quic, &endpoints, 0, 0, (struct iovec *)0, 0, (size_t *)0) == -1);
    CHECK(errno == ENETUNREACH);
    say("SOCKETS udp-quic-fallback ok");

    // --- socketpair. ---
    int sv[2];
    CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, sv) == 0);
    CHECK(send(sv[0], "pair", 4, 0) == 4);
    memset(buf, 0, sizeof(buf));
    CHECK(recv(sv[1], buf, sizeof(buf), 0) == 4);
    CHECK(memcmp(buf, "pair", 4) == 0);
    say("SOCKETS socketpair ok");

    // --- getaddrinfo through the host resolver. ---
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_INET;
    hints.ai_socktype = SOCK_STREAM;
    struct addrinfo *res = (struct addrinfo *)0;
    CHECK(getaddrinfo("127.0.0.1", "https", &hints, &res) == 0);
    CHECK(res != (struct addrinfo *)0);
    CHECK(res->ai_family == AF_INET);
    struct sockaddr_in *sin = (struct sockaddr_in *)res->ai_addr;
    CHECK(port_of(sin) == 443);
    CHECK(sin->sin_addr == 0x0100007f);
    char host[64];
    char serv[16];
    CHECK(getnameinfo(res->ai_addr, res->ai_addrlen, host, sizeof(host), serv, sizeof(serv), 0) == 0);
    CHECK(memcmp(host, "127.0.0.1", 10) == 0);
    CHECK(memcmp(serv, "https", 6) == 0);
    freeaddrinfo(res);

    res = (struct addrinfo *)0;
    CHECK(getaddrinfo("localhost", "80", &hints, &res) == 0);
    CHECK(res != (struct addrinfo *)0);
    sin = (struct sockaddr_in *)res->ai_addr;
    CHECK(sin->sin_addr == 0x0100007f);
    freeaddrinfo(res);

    res = (struct addrinfo *)0;
    CHECK(getaddrinfo("127.0.0.1", "nosuchservice", &hints, &res) == 9); // EAI_SERVICE
    CHECK(res == (struct addrinfo *)0);
    CHECK(gai_strerror(9) != (const char *)0);
    say("SOCKETS getaddrinfo ok");

    // --- SCNetworkReachability: the single path. ---
    SCNetworkReachabilityRef reach = SCNetworkReachabilityCreateWithName((CFAllocatorRef)0, "example.com");
    CHECK(reach != (SCNetworkReachabilityRef)0);
    SCNetworkReachabilityFlags flags = 0;
    CHECK(SCNetworkReachabilityGetFlags(reach, &flags) == 1);
    CHECK((flags & 2) != 0); // Reachable
    struct SCNetworkReachabilityContext ctx;
    memset(&ctx, 0, sizeof(ctx));
    CHECK(SCNetworkReachabilitySetCallback(reach, reach_callback, &ctx) == 1);
    CHECK(SCNetworkReachabilityScheduleWithRunLoop(reach, (void *)0, (void *)0) == 1);
    CHECK(reach_callback_count == 1);
    CHECK((reach_callback_flags & 2) != 0);

    struct sockaddr_in local_addr;
    make_loopback(&local_addr, 80);
    SCNetworkReachabilityRef local = SCNetworkReachabilityCreateWithAddress((CFAllocatorRef)0, (struct sockaddr *)&local_addr);
    CHECK(local != (SCNetworkReachabilityRef)0);
    CHECK(SCNetworkReachabilityGetFlags(local, &flags) == 1);
    CHECK((flags & (1u << 16)) != 0); // IsLocalAddress
    say("SOCKETS reachability ok");

    // --- Clean EOF after peer shutdown. ---
    CHECK(shutdown(client, 2) == 0);
    memset(buf, 0, sizeof(buf));
    CHECK(recv(server, buf, sizeof(buf), 0) == 0);
    say("SOCKETS eof ok");

    close(client);
    close(server);
    close(listener);
    close(udp_client);
    close(udp_server);
    close(quic);
    close(sv[0]);
    close(sv[1]);
    close(kq1);
    close(kq2);
    say("SOCKETS all ok");
    return 42;
}
