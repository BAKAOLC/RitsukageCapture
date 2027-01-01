#pragma once

#include <stdio.h>

// Each native module keeps the last failure on its calling thread. Codes
// are string literals. Cocoa descriptions are copied before the pool drains.
static _Thread_local const char *lastCode;
static _Thread_local char lastMessage[1024];

static int failCode(const char *code) {
    lastCode = code;
    return 0;
}

static int fail(NSString *message) {
    const char *text = message.UTF8String;
    if (!text) return failCode("unknown");
    lastCode = NULL;
    snprintf(lastMessage, sizeof(lastMessage), "%s", text);
    return 0;
}

static const char *lastError(const char **code) {
    *code = lastCode;
    return lastCode ? NULL : lastMessage;
}
