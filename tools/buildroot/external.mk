# This target has its own compiler, headers and initial files. Buildroot's
# ordinary single-architecture toolchain, skeleton and rootfs do not run.
ifeq ($(BR2_GLENDA),y)
GLENDA_ISAS := aarch64 riscv64 x86_64 loongarch64
GLENDA_TOOLS := $(abspath $(BR2_EXTERNAL_GLENDA_PATH)/../native)
GLENDA_SDK := $(BASE_DIR)/glenda
GLENDA_STAGE := $(BINARIES_DIR)/glenda
include $(sort $(wildcard $(BR2_EXTERNAL_GLENDA_PATH)/package/*/*.mk))
endif
