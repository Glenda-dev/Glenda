#!/usr/bin/env bash
# Run only in the separate, explicitly requested release job.
set -euo pipefail
: "${GITHUB_REPOSITORY:?}" "${GITHUB_SHA:?}" "${SUMS_SHA256:?}"
[[ ${GITHUB_REF:?} == refs/heads/?* ]]
[[ $GITHUB_SHA =~ ^[0-9a-f]{40}$ && $SUMS_SHA256 =~ ^[0-9a-f]{64}$ ]]
tag="glenda-$GITHUB_SHA"
cd "${1:?expected a downloaded release directory}"
assets=(glenda.img.zst kernel.fatelf.zst boot.index manifest.json)
for file in "${assets[@]}" SHA256SUMS; do
    [[ -s $file && -f $file && ! -L $file ]]
done
printf '%s  SHA256SUMS\n' "$SUMS_SHA256" | sha256sum --check --strict
sha256sum "${assets[@]}" | cmp - SHA256SUMS
jq -e --arg revision "$GITHUB_SHA" '
    .format == "glenda-kernel-image-1" and .revision == $revision and
    (.slices | keys) == ["aarch64", "loongarch64", "riscv64", "x86_64"]
' manifest.json >/dev/null

refs=$(gh api "repos/$GITHUB_REPOSITORY/git/matching-refs/tags/$tag" --jq '.[].ref')
if grep -Fxq "refs/tags/$tag" <<<"$refs"; then
    echo "Refusing to reuse tag $tag" >&2
    exit 1
fi
gh release create "$tag" --repo "$GITHUB_REPOSITORY" --target "$GITHUB_SHA" \
    --title "Glenda ${GITHUB_SHA:0:12}" \
    --notes "Universal UEFI boot disk for RV64, ARM64, AMD64 and LoongArch64 from $GITHUB_SHA. Verify SHA256SUMS and decompress glenda.img.zst. The disk contains all loaders, the FatELF kernel and 24 modules. Attach a separate Alpine ext4 root disk for your architecture. See https://github.com/$GITHUB_REPOSITORY/blob/$GITHUB_SHA/tools/ci/README.md" \
    "${assets[@]}" SHA256SUMS
