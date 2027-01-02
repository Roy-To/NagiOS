/* Private initramfs wrapper for the M28 measurement. PID 1 remains the
 * product executable after exec. The synthetic worker never touches Data. */
#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
#include <unistd.h>

#include "m28_real_ai_serial.h"

enum { MEMORY_MIB = 512, PAGE_BYTES = 4096, FILE_BYTES = 4 * 1024 * 1024 };
static volatile sig_atomic_t finished;

static void stop(int signal_number) { finished = signal_number; }

static void worker(void) {
    const size_t bytes = (size_t)MEMORY_MIB * 1024 * 1024;
    volatile unsigned char *pages = malloc(bytes);
    int console = open("/dev/ttyS0", O_WRONLY | O_NOCTTY | O_CLOEXEC);
    int scratch = open("/tmp/m28-workload", O_CREAT | O_EXCL | O_RDWR | O_CLOEXEC, 0600);
    unsigned char block[PAGE_BYTES] = {0};
    struct sigaction action = {.sa_handler = stop};
    sigemptyset(&action.sa_mask);
    if (pages == NULL || console < 0 || scratch < 0 ||
        sigaction(SIGTERM, &action, NULL) < 0) {
        _exit(1);
    }
    unlink("/tmp/m28-workload");
    for (size_t i = 0; i < bytes; i += PAGE_BYTES) pages[i] = 0;
    serial_record(console,
                  "nagi-m28: workload=started memory_mib=%zu cpu_workers=1 io=initramfs\n",
                  bytes / (1024 * 1024));
    size_t at = 0;
    while (!finished) {
        for (int sweep = 0; sweep < 8; ++sweep)
            for (size_t i = 0; i < bytes; i += PAGE_BYTES) pages[i]++;
        if (pwrite(scratch, block, sizeof(block), (off_t)at) != sizeof(block)) _exit(1);
        at = (at + sizeof(block)) % FILE_BYTES;
    }
    close(scratch);
    free((void *)pages);
    serial_record(console, "nagi-m28: workload=stopped signal=%d\n", (int)finished);
    _exit(0);
}

int main(int argc, char **argv) {
    (void)argc;
    pid_t child = fork();
    if (child < 0) return 1;
    if (child == 0) worker();
    const pid_t timer = fork();
    if (timer < 0) {
        kill(child, SIGTERM);
        return 1;
    }
    if (timer == 0) {
        struct timespec delay = {.tv_sec = 300};
        while (nanosleep(&delay, &delay) < 0 && errno == EINTR) {}
        _exit(kill(child, SIGTERM) == 0 ? 0 : 1);
    }
    execv("/nagi-m28-product-init", argv);
    kill(child, SIGTERM);
    kill(timer, SIGTERM);
    return 1;
}
