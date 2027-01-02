/* Opt-in measurement initramfs wrapper. The original product init remains PID 1. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <grp.h>
#include <poll.h>
#include <sched.h>
#include <signal.h>
#include <stdbool.h>
#include <stdio.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/prctl.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#include "m28_real_ai_serial.h"

enum { LOAD_LIMIT_SEC = 600, SAMPLE_WINDOW_SEC = 360, TEST_UID = 65534 };

static long now_seconds(void) {
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) < 0) _exit(1);
    return now.tv_sec;
}

static void fail(int serial, const char *stage) {
    serial_record(serial, "nagi-m28-ai: failed stage=%s errno=%d\n", stage, errno);
    _exit(1);
}

static unsigned long kib(const char *path, const char *field) {
    FILE *file = fopen(path, "re");
    if (!file) return 0;
    char line[256], name[64], unit[8];
    unsigned long value;
    while (fgets(line, sizeof(line), file)) {
        if (sscanf(line, "%63s %lu %7s", name, &value, unit) == 3 &&
            strcmp(name, field) == 0 && strcmp(unit, "kB") == 0) {
            fclose(file);
            return value;
        }
    }
    fclose(file);
    return 0;
}

static int no_model_control(const char *path) {
    FILE *file = fopen(path, "re");
    if (!file) return -1;
    char cmdline[4096];
    const bool complete = fgets(cmdline, sizeof(cmdline), file) && strchr(cmdline, '\n');
    fclose(file);
    if (!complete) {
        errno = EINVAL;
        return -1;
    }
    char *cursor;
    for (char *word = strtok_r(cmdline, " \t\n", &cursor); word;
         word = strtok_r(NULL, " \t\n", &cursor)) {
        if (strcmp(word, "nagi.m28-control=1") == 0) return 1;
    }
    return 0;
}

static void measure_control(int serial) {
    const long deadline = now_seconds() + SAMPLE_WINDOW_SEC;
    serial_record(serial, "nagi-m28-control: sample-window=started\n");
    while (now_seconds() < deadline) {
        unsigned long available = kib("/proc/meminfo", "MemAvailable:");
        if (!available) fail(serial, "control-memory");
        serial_record(serial, "nagi-m28-control: sample mem_available_kib=%lu\n", available);
        sleep(1);
    }
    serial_record(serial, "nagi-m28-control: sample-window=stopped\n");
    _exit(0);
}

static void start_engine(int output) {
    int null = open("/dev/null", O_RDWR | O_CLOEXEC);
    if (null < 0 || dup2(null, STDIN_FILENO) < 0 || dup2(output, STDOUT_FILENO) < 0 ||
        dup2(null, STDERR_FILENO) < 0 || setgroups(0, NULL) < 0 ||
        setgid(TEST_UID) < 0 || setuid(TEST_UID) < 0 ||
        prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0) {
        _exit(1);
    }
    char *const args[] = {
        "/nagi-m28-ai-completion", "--model", "/tmp/nagi-m28-ai-model/granite.gguf",
        "--prompt", "Write a long explanation of water and ice.",
        "--no-conversation", "--offline", "--no-display-prompt", "--no-warmup",
        "--no-repack", "--log-verbosity", "0", "--threads", "2", "--ctx-size", "1024",
        "--n-gpu-layers", "0", "--n-predict", "4096", "--ignore-eos", "--temp", "0", NULL,
    };
    char *const env[] = {NULL};
    execve(args[0], args, env);
    _exit(1);
}

static void measure(void) {
    int serial = open("/dev/ttyS0", O_WRONLY | O_NOCTTY | O_CLOEXEC);
    if (serial < 0) _exit(1);

    /* Let the product init mount devtmpfs/proc and detect its normal disks.
     * The fixture mounts the third, QEMU-read-only disk in a private mount
     * namespace and never mounts either product disk. */
    const long device_deadline = now_seconds() + 120;
    while (access("/proc/meminfo", R_OK) < 0) {
        if (now_seconds() >= device_deadline) fail(serial, "proc-memory");
        sleep(1);
    }
    const int control = no_model_control("/proc/cmdline");
    if (control < 0) fail(serial, "kernel-cmdline");
    if (control) measure_control(serial);

    while (access("/dev/vdc", F_OK) < 0) {
        if (now_seconds() >= device_deadline) fail(serial, "device");
        sleep(1);
    }
    if (unshare(CLONE_NEWNS | CLONE_NEWNET) < 0 ||
        mount(NULL, "/", NULL, MS_REC | MS_PRIVATE, NULL) < 0 ||
        mkdir("/tmp/nagi-m28-ai-model", 0755) < 0 ||
        mount("/dev/vdc", "/tmp/nagi-m28-ai-model", "ext4",
              MS_RDONLY | MS_NODEV | MS_NOSUID | MS_NOEXEC, "noload") < 0) {
        fail(serial, "read-only-model");
    }
    int output[2];
    if (pipe2(output, O_CLOEXEC) < 0) fail(serial, "pipe");
    unsigned long before_load = kib("/proc/meminfo", "MemAvailable:");
    if (!before_load) fail(serial, "before-load-memory");
    serial_record(serial, "nagi-m28-ai: memory phase=before-load mem_available_kib=%lu\n", before_load);
    pid_t child = fork();
    if (child < 0) fail(serial, "fork");
    if (child == 0) start_engine(output[1]);
    close(output[1]);

    char status_path[64];
    snprintf(status_path, sizeof(status_path), "/proc/%ld/status", (long)child);
    unsigned long emitted = 0;
    unsigned long pre_output_minimum = 0;
    long deadline = now_seconds() + LOAD_LIMIT_SEC;
    long sample_after = 0;
    bool live_window = false;
    const char *failure = NULL;
    while (now_seconds() < deadline) {
        struct pollfd readable = {.fd = output[0], .events = POLLIN};
        int n = poll(&readable, 1, 250);
        if (n < 0 && errno == EINTR) continue;
        if (n < 0 || (readable.revents & (POLLERR | POLLNVAL))) {
            failure = "poll";
            break;
        }
        if (readable.revents & POLLIN) {
            char discarded[4096];
            ssize_t bytes = read(output[0], discarded, sizeof(discarded));
            if (bytes <= 0) {
                failure = "output";
                break;
            }
            emitted += (unsigned long)bytes;
        }
        if (readable.revents & POLLHUP) {
            failure = "engine-exited-early";
            break;
        }
        if (!emitted) {
            unsigned long available = kib("/proc/meminfo", "MemAvailable:");
            if (!available) {
                failure = "pre-output-memory";
                break;
            }
            if (!pre_output_minimum || available < pre_output_minimum) {
                pre_output_minimum = available;
            }
            continue;
        }
        if (now_seconds() < sample_after) continue;
        unsigned long available = kib("/proc/meminfo", "MemAvailable:");
        unsigned long rss = kib(status_path, "VmRSS:");
        if (!available || !rss) {
            failure = "memory-sample";
            break;
        }
        if (!live_window) {
            if (pre_output_minimum) {
                serial_record(serial, "nagi-m28-ai: memory phase=pre-output-minimum "
                              "mem_available_kib=%lu\n", pre_output_minimum);
            }
            live_window = true;
            deadline = now_seconds() + SAMPLE_WINDOW_SEC;
            serial_record(serial, "nagi-m28-ai: generation=started\n");
        }
        serial_record(serial, "nagi-m28-ai: sample mem_available_kib=%lu engine_rss_kib=%lu "
                      "output_bytes=%lu\n", available, rss, emitted);
        sample_after = now_seconds() + 1;
    }
    int status = 0;
    if (kill(child, SIGKILL) < 0) fail(serial, "kill");
    close(output[0]);
    pid_t reaped;
    do { reaped = waitpid(child, &status, 0); } while (reaped < 0 && errno == EINTR);
    if (reaped != child || !WIFSIGNALED(status) || WTERMSIG(status) != SIGKILL) {
        fail(serial, "reap");
    }
    if (failure || !live_window) fail(serial, failure ? failure : "generation-deadline");
    unsigned long after_reap = kib("/proc/meminfo", "MemAvailable:");
    if (!after_reap) fail(serial, "after-reap-memory");
    serial_record(serial, "nagi-m28-ai: generation=stopped\n"
                  "nagi-m28-ai: memory phase=after-reap mem_available_kib=%lu\n", after_reap);
    _exit(0);
}

int main(int argc, char **argv) {
    (void)argc;
    pid_t sampler = fork();
    if (sampler < 0) return 1;
    if (sampler == 0) measure();
    execv("/nagi-m28-product-init", argv);
    kill(sampler, SIGKILL);
    return 1;
}
