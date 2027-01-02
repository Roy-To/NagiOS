#include "nagi_sdk.h"

#include <assert.h>
#include <stddef.h>

_Static_assert(NAGI_APPLICATION_SERVICE_VERSION == 1u, "application@1 service version");
_Static_assert(NAGI_PRESENTATION_COMPACT == 0, "application@1 Compact");
_Static_assert(NAGI_PRESENTATION_MEDIUM == 1, "application@1 Medium");
_Static_assert(NAGI_PRESENTATION_EXPANDED == 2, "application@1 Expanded");

static void check_surface(nagi_application_t app, nagi_presentation_class_t class_id) {
    nagi_presentation_context_t context = {
        .logical_width = 1280, .logical_height = 720, .dpi = 144,
        .touch = 1, .keyboard = 1, .pointer = 0, .class_id = class_id,
    };
    nagi_surface_id_t surface = {0};
    nagi_node_id_t node = {0};
    assert(nagi_application_surface(&app, context, &surface, &node) == 0);
    assert(surface.value == app.session_id.value);
    assert(node.value == 1);
}

static void check_rejections(nagi_application_t app) {
    nagi_presentation_context_t context = {.logical_width = 1, .logical_height = 1};
    nagi_surface_id_t surface = {17};
    nagi_node_id_t node = {23};

    assert(nagi_application_surface(NULL, context, &surface, &node) == -1);
    assert(nagi_application_surface(&app, context, NULL, &node) == -1);
    assert(nagi_application_surface(&app, context, &surface, NULL) == -1);
    context.logical_width = 0;
    assert(nagi_application_surface(&app, context, &surface, &node) == -1);
    context.logical_width = 1;
    context.logical_height = 0;
    assert(nagi_application_surface(&app, context, &surface, &node) == -1);
    context.logical_height = 1;
    context.class_id = (nagi_presentation_class_t)3;
    assert(nagi_application_surface(&app, context, &surface, &node) == -1);
    context.class_id = (nagi_presentation_class_t)-1;
    assert(nagi_application_surface(&app, context, &surface, &node) == -1);
    assert(surface.value == 17);
    assert(node.value == 23);
}

int main(void) {
    const nagi_app_id_t id = {UINT64_C(0x8123456789abcdef)};
    const nagi_app_session_id_t sessions[] = {
        {1}, {UINT64_C(0x8000000000000001)}, {UINT64_MAX}
    };
    for (size_t i = 0; i < sizeof sessions / sizeof sessions[0]; ++i) {
        nagi_application_t app = nagi_application_open(id, sessions[i]);
        assert(app.app_id.value == id.value);
        assert(app.session_id.value == sessions[i].value);
        check_surface(app, NAGI_PRESENTATION_COMPACT);
        check_surface(app, NAGI_PRESENTATION_MEDIUM);
        check_surface(app, NAGI_PRESENTATION_EXPANDED);
        check_rejections(app);
    }
    return 0;
}
