#ifndef EHPANDA_H
#define EHPANDA_H

#include <stdint.h>
#include <stdbool.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Downloads one reader image with the Rust image pipeline.
 * cookie_header may be empty or a raw "k=v; k2=v2" Cookie header.
 * page_url is the /s/ page used as Referer and for one expired-URL refresh;
 * it may be empty.
 * Returns JSON (free with ehpanda_free_string):
 *   {ok:true, path, image_url, byte_len, width, height}
 *   {ok:false, error_code, error}
 */
char *ehpanda_fetch_image(const char *cookie_header, const char *image_url, const char *page_url);

/* Returns a heap-allocated version string. */
char *ehpanda_version(void);

/* Frees any string returned by this library. */
void ehpanda_free_string(char *ptr);

#ifdef __cplusplus
}
#endif

#endif
