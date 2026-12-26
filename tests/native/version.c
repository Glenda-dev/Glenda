// A no-op HTTP extension built with the exact server's generated headers.
// Compile the same source twice, changing only the module version.
#include <ngx_config.h>
#include <ngx_core.h>
#include <ngx_http.h>

static ngx_int_t start(ngx_cycle_t *cycle) {
    (void)cycle;
    return NGX_OK;
}

static ngx_http_module_t context;
static ngx_module_t probe = {
    .ctx_index = NGX_MODULE_UNSET_INDEX,
    .index = NGX_MODULE_UNSET_INDEX,
    .version = nginx_version - VERSION_DELTA,
    .signature = NGX_MODULE_SIGNATURE,
    .ctx = &context,
    .type = NGX_HTTP_MODULE,
    .init_module = start,
};
ngx_module_t *ngx_modules[] = {&probe, NULL};
char *ngx_module_names[] = {"glenda_version_module", NULL};
