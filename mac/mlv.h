// The functions of finder/src/lib.rs.
#include <stdbool.h>
#include <stdint.h>

// What isn't known is 0 or empty.
typedef struct {
	uint32_t width, height, iso, channels, sample_rate;
	double fps, seconds, focal_length, f_number, exposure;
	char camera[64], lens[64], date[32];
} MlvDetails;

bool mlv_details(const char *path, MlvDetails *out);
uint8_t *mlv_picture(const char *path, uint32_t max, uint32_t *width, uint32_t *height);
void mlv_free_picture(uint8_t *rgba, uint32_t width, uint32_t height);
