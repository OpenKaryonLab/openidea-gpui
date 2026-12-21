// Optional Linux launcher for hosts with transparent huge pages set to "always".
// The per-process policy is inherited by children, including run configurations.
#define _GNU_SOURCE
#include <errno.h>
#include <libgen.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/prctl.h>
#include <unistd.h>

int main(int argc, char **argv) {
    (void)argc;
    char *exe = realpath("/proc/self/exe", NULL);
    if (!exe) {
        perror("Cannot locate the KaryoForge launcher");
        return 1;
    }
    char *client = NULL;
    if (asprintf(&client, "%s/karyoforge-gpui", dirname(exe)) < 0) {
        perror("Cannot resolve KaryoForge");
        free(exe);
        return 1;
    }
    free(exe);
    if (prctl(PR_SET_THP_DISABLE, 1UL, 0UL, 0UL, 0UL) != 0) {
        perror("Cannot disable transparent huge pages, continuing with the system default");
    }
    argv[0] = client;
    execv(client, argv);
    int status = errno == ENOENT ? 127 : 126;
    perror(client);
    free(client);
    return status;
}
