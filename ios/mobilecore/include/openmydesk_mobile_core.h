#ifndef OPENMYDESK_MOBILE_CORE_H
#define OPENMYDESK_MOBILE_CORE_H
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
void omd_string_free(char *value);
void *omd_filedrop_start(const char *server, const char *target, const char *code, const char *name);
void *omd_controller_start(const char *server, const char *target, const char *password, const char *name);
char *omd_controller_poll(void *handle, uint32_t timeout_ms);
char *omd_controller_authenticate(void *handle, const char *secret);
char *omd_controller_send_input(void *handle, uint32_t kind, int32_t x, int32_t y, const char *text);
char *omd_controller_send_lock(void *handle);
char *omd_controller_set_lock_on_disconnect(void *handle, int enabled);
char *omd_controller_ack_frame(void *handle);
char *omd_controller_send_files(void *handle, const char *files_json);
char *omd_controller_download_file(void *handle, uint32_t offer, uint32_t index, const char *destination);
void omd_controller_close(void *handle);
#ifdef __cplusplus
}
#endif
#endif
