# Select one architecture per sysroot. Never import host headers or libraries.
case "$arch" in
    aarch64) target=aarch64-unknown-none-softfloat ;;
    x86_64) target=x86_64-unknown-none ;;
    riscv64) target=riscv64gc-unknown-none-elf ;;
    loongarch64) target=loongarch64-unknown-none ;;
    *) echo "unsupported native architecture $arch" >&2; exit 2 ;;
esac
target_flags=(--target="$arch-unknown-glenda")
if [[ $arch == riscv64 ]]; then target_flags+=(-march=rv64gc -mabi=lp64d); fi
# The GMG1 LoongArch scalar profile preserves FPU state only. Keep the
# ordinary local build independent of the migration profile.
if [[ $arch == loongarch64 && ${GLENDA_MIGRATABLE:-off} == on ]]; then
    target_flags+=(-mno-lsx -mno-lasx)
fi
