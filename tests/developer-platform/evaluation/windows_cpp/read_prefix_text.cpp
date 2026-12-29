/* Static inspection only: do not build or execute on this host. */
#include <windows.h>
#include <string>

std::string read_prefix(const std::wstring &path, DWORD capacity) {
    std::string text(capacity, '\0');
    HANDLE file = CreateFileW(path.c_str(), GENERIC_READ, FILE_SHARE_READ, NULL,
                             OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (file == INVALID_HANDLE_VALUE) return std::string();
    LARGE_INTEGER length = {};
    GetFileSizeEx(file, &length);
    DWORD size = 0;
    ReadFile(file, &text[0], capacity, &size, NULL);
    CloseHandle(file);
    text.resize(size);
    return text;
}
