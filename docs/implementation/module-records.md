# 模块声明、装配和保底产品

本文记录当前实现和可复现检查。规范以 [MODULE_ABI_V1](../design/MODULE_ABI_V1.md) 和 [BUILD_SYSTEM_V1](../design/BUILD_SYSTEM_V1.md) 为准。

## 从声明到索引

普通 `check`、`plan` 会解析所选服务声明、接口快照、导入导出和绑定。`--contracts DIR` 额外将结果写入一个尚不存在的目录。每个包和模式都有独立的 `packages/包名/模式/module.abi`，另有 `idl/*.json` 和 `checks.json`。检查过程不签发权限。

`--assembly FILE` 接受独立的宿主 TOML。文件名相对 TOML 所在目录解析。顶层列出 index-id、kernel、kernel-sha256、development、minimal、features，可给出预期 index-sha256。每项 module 列出 id、name、mode、file、file-sha256、record-sha256，每个 module.slice 指定 target、osabi、version、flags、runtime、runtime-sha256、language-sha256。每项 instance 指定 number、package、role、flags、threads、plan，需要消除歧义时由 providers 选择同名服务实例。工具先核对文件与声明、逐片验证实际 ELF 和元数据，再根据计划解析连接、检查拓扑并生成 GMI1。给定预期索引摘要时还会复核交付集合和实例授权。与 `--contracts` 一起使用可读回 `boot.index`。具体的完整输入可见 [独立检查脚本](../../tests/contracts/module_records.py)。

## 验证步骤

从仓库根目录启动，假定已配置本机签名材料、离线 LLGo 工具和各目标的工具链。使用未占用的输出目录。

```sh
glenda --config aarch64-uefi-rescue --offline check --contracts /tmp/glenda-contracts
glenda --config aarch64-uefi-rescue --offline run -v
product=target/image/glenda-aarch64-uefi-rescue/debug/aarch64
python3 -B tests/contracts/module_records.py --glenda "$(command -v glenda)" "$product"
glenda --config aarch64-uefi-rescue --offline run --dev-slice -v
python3 -B tests/contracts/module_records.py --glenda "$(command -v glenda)" "$product/dev-slice"
```

脚本用 Python 独立读取实际 GMI1、GMA1、FatELF、GMD1、GMM1 及运行时描述，生成检查输入并比对重建的索引与两个声明。测试还会修改预期索引摘要、特性位、线程数、模块模式和 ELF 类型。最后一项会重算交付文件的摘要并去掉可选的预期索引，让工具必须检查真实 ELF。脚本只修改临时副本。

## 范围

- 空模块产品使用最小 GMI1。保底产品使用经独立签名批准的两个固定服务 execution 和 memory，每个实例一线程。LLGo 生成 LLVM IR，经目标编译器和可重定位链接形成 ET_REL。装配时逐片执行受限重定位检查。启动时验证交付摘要和签名，再选择本机片。开发单片与发布四片的批准域不同。
- AArch64 保底启动路径检查 GMS1 和 GHT1、受信承载登记、独立只读区、生命周期及资源退役。工作入口只支持审核过的固定栈调用和两种角色。没有覆盖任意 Go 包、所有运行时扩展、动态替换或全部架构的保底调度。
- 带 GFQ1 的授权产品另行校验四片 memory 模块和声明。实际 QEMU Deferred 数据区只接受显式审批，不能作为实机共享一致性的证据。
- 现有 revision 7 JSON 保留兼容读取。原生应用、虚拟化和常规 Linux Persona 的既有服务仍经专门的产品授权路径交付。它们尚未全部迁移到保底产品的装配和执行机制。
