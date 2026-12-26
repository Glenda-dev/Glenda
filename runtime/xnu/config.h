// XNU's medium kernel limits. This freestanding scheduler configuration
// admits a single processor and two preallocated internal tasks.
#define CONFIG_THREAD_MAX 2560
#define CONFIG_TASK_MAX 1024

// Upstream LLVM does not implement Apple's kernel allocator signatures.
// Unreachable typed-allocation sites are parsed conservatively. The build
// rejects allocator dependencies or this marker in the linked program.
#define __builtin_xnu_types_compatible __builtin_types_compatible_p
#define __builtin_xnu_type_summary(t) KT_SUMMARY_MASK_ALL_GRANULES
#define __builtin_xnu_type_signature(t) "UNSUPPORTED_XNU_ALLOCATOR"
