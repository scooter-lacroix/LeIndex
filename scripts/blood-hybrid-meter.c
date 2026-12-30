/* Measure the exec'd probe, not Python's growing report address space. */
#define _GNU_SOURCE
#include <errno.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static uint64_t nanos(struct timespec t) {
    return (uint64_t)t.tv_sec * UINT64_C(1000000000) + (uint64_t)t.tv_nsec;
}

int main(int argc, char **argv) {
    struct timespec start, end;
    if (argc < 3 || clock_gettime(CLOCK_MONOTONIC, &start) != 0)
        return 126;
    pid_t child = fork();
    if (child < 0)
        return 126;
    if (child == 0) {
        execv(argv[2], argv + 2);
        perror("exec benchmark probe");
        _exit(127);
    }
    int status;
    struct rusage usage;
    while (wait4(child, &status, 0, &usage) < 0) {
        if (errno != EINTR)
            return 126;
    }
    if (clock_gettime(CLOCK_MONOTONIC, &end) != 0)
        return 126;
    int code = WIFEXITED(status) ? WEXITSTATUS(status) : 128 + WTERMSIG(status);
    FILE *metrics = fopen(argv[1], "w");
    if (metrics == NULL)
        return 126;
    int written = fprintf(metrics,
        "{\"wall_ns\":%" PRIu64 ",\"cpu_user_s\":%.6f,\"cpu_system_s\":%.6f,"
        "\"maximum_rss_kib\":%ld,\"major_faults\":%ld,"
        "\"file_input_blocks\":%ld,\"file_output_blocks\":%ld}\n",
        nanos(end) - nanos(start),
        (double)usage.ru_utime.tv_sec + (double)usage.ru_utime.tv_usec / 1000000.,
        (double)usage.ru_stime.tv_sec + (double)usage.ru_stime.tv_usec / 1000000.,
        usage.ru_maxrss, usage.ru_majflt, usage.ru_inblock, usage.ru_oublock);
    if (fclose(metrics) != 0 || written < 0)
        return 126;
    return code;
}
