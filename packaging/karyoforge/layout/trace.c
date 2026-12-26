#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <stdatomic.h>
#include <unistd.h>
#include <fcntl.h>

// Training builds only. Store each function's first call site relative to the PIE base.
extern char __executable_start[];
#define MAX 1048576u
static _Atomic unsigned next;
static _Atomic uintptr_t offsets[MAX];

void __sanitizer_cov_trace_pc_guard_init(uint32_t *first, uint32_t *last) {
    (void)first; (void)last;
}

void __sanitizer_cov_trace_pc_guard(uint32_t *guard) {
    if (__atomic_load_n(guard, __ATOMIC_RELAXED)) return;
    if (__atomic_exchange_n(guard, 1, __ATOMIC_RELAXED)) return;
    unsigned i = atomic_fetch_add_explicit(&next, 1, memory_order_relaxed);
    uintptr_t pc = (uintptr_t)__builtin_return_address(0);
    if (i < MAX) atomic_store_explicit(&offsets[i], pc - (uintptr_t)__executable_start - 1, memory_order_relaxed);
}

__attribute__((destructor)) static void save_order(void) {
    const char *path = getenv("KF_TRAIN_ORDER");
    if (!path || !*path) return;
    unsigned n = atomic_load(&next);
    if (!n || n > MAX) return;
    int fd = open(path, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0600);
    if (fd < 0) return;
    FILE *f = fdopen(fd, "w");
    if (!f) {
        close(fd);
        return;
    }
    for (unsigned i=0; i<n; i++) {
        uintptr_t pc = atomic_load(&offsets[i]);
        if (pc) fprintf(f, "%lx\n", (unsigned long)pc);
    }
    fclose(f);
}
