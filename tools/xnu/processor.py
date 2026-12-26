"""Route XNU processor timers through the KHI carrier."""
from pathlib import Path
import sys
src = Path("osfmk/kern/processor.c").read_text()
start = src.index("static timer_call_func_t running_timer_funcs[] =")
end = src.index("static_assert", start)
src = src[:start]+"""
extern void carrier_quantum_expire(timer_call_param_t, timer_call_param_t);
static void unsupported_timer(timer_call_param_t p0, timer_call_param_t p1) {
    __builtin_trap();
}
static timer_call_func_t running_timer_funcs[] = {
    [RUNNING_TIMER_QUANTUM] = carrier_quantum_expire,
    [RUNNING_TIMER_PREEMPT] = unsupported_timer,
    [RUNNING_TIMER_PERFCONTROL] = unsupported_timer,
};
""" + src[end:]
Path(sys.argv[1]).write_text(src)
