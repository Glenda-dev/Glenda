// Keep the machine-independent clock code on KHI ticks. Neither physical
// register reader is an admitted entry on the hosted carrier.
#define mach_absolute_time unavailable_physical_time
#define mach_approximate_time unavailable_approximate_time
#define clock_get_system_nanotime unavailable_platform_nanotime
#include <arm/rtclock.c>
#undef clock_get_system_nanotime
#undef mach_absolute_time
extern uint64_t mach_absolute_time(void);
#include <khi_system_time.inc>

rtclock_data_t RTClockData;
static uint32_t boot_hz;
void PE_register_timebase_callback(timebase_callback_func callback) {
  struct timebase_freq_t frequency = {.timebase_num = boot_hz,
                                      .timebase_den = 1};
  callback(&frequency);
}
void carrier_clock_start(uint32_t hz) {
  boot_hz = hz;
  rtclock_early_init();
}
