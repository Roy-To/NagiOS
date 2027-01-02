/* Serial records shared by the opt-in M28 measurement wrappers.
 *
 * PID 1 logs to the same port and writes a message and its newline separately,
 * so a record can arrive while PID 1's line is still open. musl's dprintf also
 * splits output longer than its 80-byte buffer. Either one joins two writers'
 * text on one line, which the evidence check rejects. Start each record on its
 * own line and hand it to the terminal in one write. Kernel messages can still
 * split a record; the evidence check must keep rejecting that. */
#ifndef NAGI_M28_REAL_AI_SERIAL_H
#define NAGI_M28_REAL_AI_SERIAL_H

#include <errno.h>
#include <stdarg.h>
#include <stdio.h>
#include <sys/types.h>
#include <unistd.h>

__attribute__((format(printf, 2, 3)))
static void serial_record(int serial, const char *format, ...) {
    char record[256] = "\n";
    va_list arguments;
    va_start(arguments, format);
    const int length = vsnprintf(record + 1, sizeof(record) - 1, format, arguments);
    va_end(arguments);
    /* A missing record fails the evidence check; a truncated one could mislead. */
    if (length < 0 || (size_t)length >= sizeof(record) - 1) return;
    const size_t total = (size_t)length + 1;
    for (size_t sent = 0; sent < total;) {
        const ssize_t written = write(serial, record + sent, total - sent);
        if (written < 0 && errno == EINTR) continue;
        if (written <= 0) return;
        sent += (size_t)written;
    }
}

#endif
