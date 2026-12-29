# windows_cpp — C++ source input (PROVISIONAL, NDP-A028)

`read_prefix_text.cpp` is one small, self-made C++ file (`std::string`, `std::wstring` and
four Win32 calls). It exists so the migration report has a fixture whose input is C++
(`.cpp`) rather than C. No third-party or external project code was copied, fetched or
built, and no build script of any project is run.

| Line | Content | Expected observation |
|---|---|---|
| 2 | `#include <windows.h>` | rule `WIN-HEADER`, `unsupported` |
| 7 | `CreateFileW(...)` | rule `WIN-FILE-OPEN`, `unsupported` |
| 11 | `GetFileSizeEx(...)` | a real Win32 API the bundled rules do not list: `unresolved` row |
| 13 | `ReadFile(...)` | rule `WIN-FILE-READ`, `unsupported` |
| 14 | `CloseHandle(...)` | rule `WIN-HANDLE-CLOSE`, `unsupported` |

Routing: `report.py --fixture windows_cpp` reads this source through the handwritten
report-v1 snapshot
`tests/developer-platform/api/windows_cpp/read_prefix_text.report-v1.json` (not scanner
output) and the existing Windows diagnosis. The Linux diagnosis and the UI checks are
`unsupported` for this fixture. Stage 2 (host build) is `unsupported` with reason
`unsupported_language`: only the approved portable C fixture is ever compiled, so no
compiler starts for a `.cpp` input.

Limits: static reading only; the file is never compiled, linked or run. The diagnosis
is lexical evidence matching, not a C++ parse, so it does not resolve templates,
overloads, macros, namespaces or `#ifdef` guards. Host-only; not Nagi target acceptance
(`target_acceptance` stays `not_run`).
