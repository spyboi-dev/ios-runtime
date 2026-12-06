// Guest libSystem memory functions.
//
// The survey stub dylibs zero their struct return buffers
// with compiler-emitted memset calls. Those calls must land
// on a real implementation: a trap stub returning zero
// would leave the caller's return buffer uninitialized.
// This tiny guest dylib provides the memory functions the
// stub set (and guest apps) bind against libSystem.
//
// Built freestanding with -fno-builtin so the compiler
// does not turn these loops back into calls to themselves.

typedef unsigned long guest_size_t;

void *memset(void *dst, int value, guest_size_t count) {
    unsigned char *out = (unsigned char *)dst;
    unsigned char byte = (unsigned char)value;
    guest_size_t i = 0;
    if (count >= 8) {
        unsigned long word = byte;
        word |= word << 8;
        word |= word << 16;
        word |= word << 32;
        while (i + 8 <= count) {
            *(unsigned long *)(out + i) = word;
            i += 8;
        }
    }
    while (i < count) {
        out[i] = byte;
        i++;
    }
    return dst;
}

void *memcpy(void *dst, const void *src, guest_size_t count) {
    unsigned char *out = (unsigned char *)dst;
    const unsigned char *in = (const unsigned char *)src;
    guest_size_t i = 0;
    while (i + 8 <= count) {
        *(unsigned long *)(out + i) = *(const unsigned long *)(in + i);
        i += 8;
    }
    while (i < count) {
        out[i] = in[i];
        i++;
    }
    return dst;
}

void *memmove(void *dst, const void *src, guest_size_t count) {
    unsigned char *out = (unsigned char *)dst;
    const unsigned char *in = (const unsigned char *)src;
    if (out == in || count == 0) {
        return dst;
    }
    if (out < in) {
        return memcpy(dst, src, count);
    }
    guest_size_t i = count;
    while (i > 0) {
        i--;
        out[i] = in[i];
    }
    return dst;
}

void bzero(void *dst, guest_size_t count) {
    memset(dst, 0, count);
}

int memcmp(const void *a, const void *b, guest_size_t count) {
    const unsigned char *left = (const unsigned char *)a;
    const unsigned char *right = (const unsigned char *)b;
    for (guest_size_t i = 0; i < count; i++) {
        if (left[i] != right[i]) {
            return left[i] < right[i] ? -1 : 1;
        }
    }
    return 0;
}

guest_size_t strlen(const char *text) {
    guest_size_t i = 0;
    while (text[i] != 0) {
        i++;
    }
    return i;
}
